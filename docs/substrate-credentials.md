# Credentials and Network for Agents in Substrate

DOT Deck (`dot-agent-deck`) gives an AI coding agent running in Agent Substrate its model and git credentials without the agent ever holding them, and limits which sites it can reach. Name the Kubernetes Secrets once with `dot-agent-deck substrate set`, in **Settings → Substrate** in the desktop app or with `,` in the TUI; when an agent is blocked from a site it needs, allow it from the agent's card or with `dot-agent-deck substrate allow`. Connecting a deck to Substrate is covered in [Run Agents in Agent Substrate](substrate.md).

## Which credential each agent gets

| Setting | Names | Sent to | Used by |
| --- | --- | --- | --- |
| `anthropic_key_secret` | `namespace/secret/key`, a Secret holding an Anthropic API key | `api.anthropic.com` | Claude Code, and OpenCode with Anthropic models |
| `openai_key_secret` | `namespace/secret/key`, a Secret holding an OpenAI API key | `api.openai.com` | Codex, and OpenCode with OpenAI models |
| `git_token_secret` | `namespace/secret`, a Secret with two keys: `basic` and `token` | `basic` to each host in `git_hosts`, for `git` over HTTPS; `token` to `api.github.com`, for `gh` | every agent |
| `git_hosts` | the git hosts, comma-separated (`github.com` when unset) | | every agent's `git` |

The agent starts with a placeholder where the key would be, such as `ANTHROPIC_API_KEY` for Claude Code, `CODEX_API_KEY` and a `~/.codex/auth.json` sign-in for Codex, `GH_TOKEN` for `gh`, and a git setting that sends the placeholder to each git host. Substrate's gateway swaps the placeholder for the Secret's value on the agent's requests to that host, so the key is not in the sandbox: the agent's environment and files hold only the placeholder. An agent whose Secret is not named starts without that credential. A change to these settings applies the next time an agent starts, a restarted role included. A role restarted as another agent, such as Codex in place of Claude Code, gets the new agent's credential and loses the old one's.

Nothing else from the deck's machine is sent along: an agent in Substrate, a role that moves there included, does not get your environment variables unless its role names them ([Give a role an environment variable](#give-a-role-an-environment-variable)).

Codex in Substrate has been checked against a stand-in for OpenAI, not against OpenAI with a real key: `codex exec` sends its requests through Substrate's gateway, which adds the key. Interactive Codex has been checked only in a container outside Substrate, where it starts signed in and sends the placeholder. The agent image the deck builds holds Claude Code only, so add Codex to your image to run it.

Pi, Devin and Antigravity get the git token (`git` and `gh`) and no model key: the deck has not yet checked how each of them reads one in Substrate, so give them their model credential another way for now.

The settings name Secrets; none holds a key, so every client shows them as plain values. Each is optional and none has a default, apart from `git_hosts`.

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

2. Let Substrate's credential provider read Secrets in that namespace for the deck's atespace (the `atespace` setting; `substrate show` prints it). In the `k8s-credential-provider-namespace-policy` ConfigMap in `ate-system`, list it under `namespace-policy.yaml`, then restart the provider:

   ```yaml
   policies:
   - atespace: <the deck's atespace>
     allowedNamespaces:
     - agent-secrets
   ```

   ```bash
   kubectl -n ate-system rollout restart deployment/k8s-credential-provider
   ```

3. Name the Secrets on the deck:

   ```bash
   dot-agent-deck substrate set anthropic_key_secret agent-secrets/anthropic/api-key
   dot-agent-deck substrate set openai_key_secret agent-secrets/openai/api-key
   dot-agent-deck substrate set git_token_secret agent-secrets/github
   dot-agent-deck substrate set git_hosts github.com,gitlab.example.com
   ```

   In the desktop app, set the same keys in **Settings → Substrate**; in the TUI, press `,` and edit them in **Substrate connection**.

A key pasted into a setting is refused, so a key cannot end up in the deck's settings file by mistake.

## Give a role an environment variable

An agent in Substrate starts with the variables the deck and the sandbox set for it, and none of yours. To give an orchestration role one of yours, such as a log level or a region, name it in the role's `env_passthrough` in `.dot-agent-deck.toml`:

```toml
[[orchestrations.roles]]
name = "coder"
command = "claude"
runs_in = "substrate"
env_passthrough = ["RUST_LOG", "AWS_REGION"]
```

List names, not values: the agent gets the value the variable has where the deck's daemon runs, and nothing for one that is not set there. Restart the daemon after changing a value. Adding or removing a name asks for the orchestration's [approval](project-trust.md) again, in the desktop app and the TUI alike, and reaches a running role when it restarts. The **New agent** form has no such setting, so an agent started from it gets none of your variables.

Do not pass a credential this way: the sandbox, and every snapshot of it, would hold the value. The deck refuses a name that reads like one (`GITHUB_TOKEN`, `AWS_SECRET_ACCESS_KEY`, `OTEL_EXPORTER_OTLP_HEADERS`) or that it sets itself (`ANTHROPIC_API_KEY`, `PATH`) when it loads the file, and refuses to start the role when a value looks like a key, a token or an address with a password. A restart is refused for the same reason, and the running agent is left as it is. It cannot recognise every secret, so check what you name. For a model key or a git token, name its Secret instead ([Put a key in the cluster](#put-a-key-in-the-cluster)).

The deck also refuses, whatever its value, a name that can make programs run other code: the loader's (`LD_PRELOAD` and any other `LD_*` or `DYLD_*`), a shell's startup files and prompts (`BASH_ENV`, `ENV`, `PROMPT_COMMAND`, `IFS`), an interpreter's options and module paths (`NODE_OPTIONS`, `PYTHONPATH`, `PYTHONSTARTUP`, `PERL5OPT`, `RUBYOPT`, `JAVA_TOOL_OPTIONS`), and every `GIT_*` except `GIT_AUTHOR_*` and `GIT_COMMITTER_*`. If an agent needs one of these, write it into the role's `command`, as in `NODE_OPTIONS=--max-old-space-size=8192 claude`.

A role that runs on the deck's machine is not affected: it gets the daemon's environment, as before.

## Subscriptions and cloud identities

- **A Claude subscription or a ChatGPT login: not offered yet.** Agents in Substrate use API keys.
- **Cloud identities: not available.** With Substrate 1.0.1, a sandbox cannot use the cluster's cloud identity to reach a model provider, such as Amazon Bedrock or Google Vertex AI through workload identity. Claude Code can also reach Bedrock with a Bedrock API key in `AWS_BEARER_TOKEN_BEDROCK`; the deck does not set that up, and that route has not been tested with the deck.

## What an agent can reach

An agent in Substrate reaches these hosts, and is blocked from every other:

- the hosts its credentials go to (above);
- the git hosts in `git_hosts`;
- common package registries: `registry.npmjs.org`, `pypi.org`, `files.pythonhosted.org`, `crates.io`, `index.crates.io`, `static.crates.io`, `proxy.golang.org`, `sum.golang.org`, `github.com`, `codeload.github.com`, `objects.githubusercontent.com`, `raw.githubusercontent.com`, `ghcr.io` and `deb.debian.org`;
- the hosts in the deck's `network.allow` setting;
- for an orchestration role, the hosts in its `network` list;
- the hosts allowed for that agent from its card.

`dot-agent-deck substrate show` prints the deck's part of the list as `every agent may reach: …`.

| Setting | Default | What it is |
| --- | --- | --- |
| `network.allow` | — | Hosts every agent on this deck may reach, comma-separated: `docs.example.com,*.example.org`. A `*.` covers one level of subdomain. No scheme, port or path. |
| `network.defaults` | on | `off` drops the package registries from the list. |

Changing either setting reaches the agents already running as well as new ones, so a site you take out is withdrawn from them too. A change that adds a site is refused, and nothing is saved, when a running agent has no room for it; one that only takes sites out is always saved. A change made by hand in the deck's settings file reaches running agents the next time an agent in Substrate starts or restarts.

An agent's list holds at most 256 entries. An entry is one host, or one wildcard such as `*.example.org`, which covers many hosts but counts once. An agent whose list would be longer does not start, and the deck says how long the list is.

To give one orchestration role more, add `network` to the role in `.dot-agent-deck.toml`. Changing it asks for the orchestration's [approval](project-trust.md) again:

```toml
[[orchestrations.roles]]
name = "coder"
command = "claude"
runs_in = "substrate"
network = ["docs.rs", "*.crates.io"]
```

## When an agent is blocked

When an agent looks up a site it may not reach, its card says so: `Blocked: pypi.org`, or `Blocked: pypi.org (+1 more)` for several, and its badge reads `Substrate · blocked`. `dot-agent-deck daemon status` names the site in its `BLOCKED` column. The deck notices most blocked sites, not all: a program that connects to an address directly, or looks names up its own way, is blocked without the card saying so.

Allow a site in either client, from the CLI or by voice:

- **TUI:** select the agent's card and press `b` (the `blocked_hosts` key in [Keyboard Shortcuts](keyboard-shortcuts.md)). **Blocked hosts** lists each site, how many times it was blocked and when last. `Up` / `Down` (or `k` / `j`) choose a site, `a` is **Allow for this agent**, `d` is **Allow on this deck**, and `Escape` closes the list. The site you chose stays chosen when new ones arrive; if it leaves the list, choose one again.
- **Desktop app:** the agent's row on the dashboard shows the same line, in the Table and Cards views; click it to open the same list, choose a site, and press **Allow for this agent** or **Allow on this deck**. The agent's open pane shows the line too.
- **Voice:** say "allow the blocked site", naming the agent when more than one agent on the dashboard has blocked sites, or when the dashboard's filter hides it ([Voice Control](desktop/voice.md)). With an agent's list open, it means that agent. When the agent has one blocked site it is allowed for that agent; with several, the list opens so you can choose, because site names are easy to mishear. When its card says `Network not updated` and no site is blocked, the list opens to say why. Allowing a site for the whole deck is a press of its button, not a voice command.
- **CLI:** `dot-agent-deck substrate allow pypi.org --pane <pane id>` allows it for one agent, and `dot-agent-deck substrate allow pypi.org --deck` for the deck.

**Allow for this agent** lets that agent reach the site from then on; agents started later do not get it. **Allow on this deck** adds the site to `network.allow`, so every agent on this deck in Substrate reaches it, the ones running now included. To allow a site for an orchestration role every time it starts, add it to the role's `network` (above); the list says so too.

When a site cannot be allowed for an agent, it stays blocked and that agent's list does not change: the list, the CLI and voice say why, such as the agent's list being full at 256 entries or the cluster refusing the change. While a restarted agent is still starting, an allow for that agent can be refused as over the limit even though it fits, when its list is close to 256 entries; allow the site again once the agent has started. **Allow on this deck** first checks that every running agent in Substrate has room for the site, and saves nothing when one has not. Once the site is saved, agents started from then on reach it, and so do the running agents that were updated.

A running agent the cluster refuses after **Allow on this deck** keeps its list: the message names it, its card says `Network not updated` (after its blocked sites, if any), and its **Blocked hosts** list says why, in both clients. The deck tries that agent again the next time a site is allowed on the deck, when another agent starts, and when the agent restarts; to let that agent reach one site before then, use **Allow for this agent**. An agent that is still starting, or whose network another change is updating, does not hold up the answer to **Allow on this deck**: the message names it as still being updated, the update goes on once the agent is ready, and its card says so if the update fails. **Allow for this agent** on such an agent answers that the site is still being allowed; if that fails later, the card does not say so and the site stays blocked, so allow it again to see why. Closing an agent's pane drops any update still waiting for it.

When the cluster does not confirm a change to an agent's network, the change is reported as not made, the card says `Network not updated`, and the deck writes the agent's network again, from the settings as they are by then, until the cluster confirms it.

A restarted orchestration role, a `clear = true` worker started over included, gets the `network` its newly approved `.dot-agent-deck.toml` gives it: a host removed from the list is no longer reachable, a host added is, and sites allowed for that agent or on the deck stay allowed. A site allowed on the deck that this agent missed, and that does not fit beside the role's `network` (an agent's list holds at most 256 entries), does not hold the restart up: the role restarts without it, and its card says `Network not updated` in both clients. Sites taken out of the deck's settings are withdrawn even then.

When the deck refuses such a restart, the running agent keeps its own network, with any site allowed on the deck meanwhile. If the cluster then refuses to put that network back, the restart's error says so, the agent's card says `Network not updated`, and the deck tries again until the cluster takes it. Allowing a site for that agent meanwhile also puts its own network and credentials back.

Allowing needs a daemon from this release. An older one refuses with "This deck's daemon cannot allow hosts", followed by how to restart it on the current version.

## What a sleeping agent's snapshot holds, and who can read it

When an agent in Substrate goes to sleep, Substrate saves its whole sandbox, memory included, as a snapshot, and restores it on wake. A snapshot holds the agent's conversation, the files it wrote and its terminal. It holds no model or git credential set up on this page, because the agent only ever has the placeholders. A subscription or login placed inside the sandbox would be in it; the deck does not place one.

Snapshots are kept in the object storage Substrate is installed with, under the deck's atespace, and a copy sits on the worker node until Substrate removes it. These can read a snapshot:

- whoever can read that storage bucket;
- root on the worker node;
- Substrate's control plane;
- anyone with the editor role on the deck's atespace, who can start a new sandbox from a sleeping agent's snapshot, memory included.

Substrate 1.0.1 does not encrypt snapshots per sandbox. The deck cannot narrow who reads them: that is the cluster operator's to decide, through who gets the bucket, the worker nodes and the atespace's editor role. To keep an agent from ever being snapshotted, set `sleep_after` to `off` ([Sleeping agents](substrate.md#sleeping-agents)).

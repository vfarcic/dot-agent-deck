# A KinD cluster with Agent Substrate, for developing the deck's Substrate support

PRD #2662 makes the deck a client of [Agent Substrate](https://github.com/agent-substrate/substrate). `scripts/substrate-kind.sh` gives a developer a local KinD cluster with Substrate installed, pinned to the version the deck is tested against, and the details the deck needs to reach it. Nothing in CI runs it, and the deck never installs Substrate for a user: a user brings a cluster.

**Linux with Docker Engine only.** The script writes the KinD node's address on the `kind` Docker network as the control API's and the router's address, and only Docker Engine on Linux routes that network to the host. Docker Desktop (macOS, and Docker Desktop on Linux or Windows) keeps it inside its own VM, where the deck's daemon cannot reach it, so `up` and `atespace` refuse another OS, and an active Docker engine that is Docker Desktop, is not Linux or is not on a local socket (a `tcp://` or `ssh://` `DOCKER_HOST` or context), before they create or change anything. The engine checked is the one the Docker CLI itself resolves (`docker context inspect`), so its own precedence between `DOCKER_HOST`, `DOCKER_CONTEXT` and `docker context use` decides; Docker 29 uses `DOCKER_HOST` whenever it is set. `up` also refuses, before writing the env file, a node address this machine cannot open a connection to.

## Use it

```sh
scripts/substrate-kind.sh up       # create the cluster, install Substrate, expose it, write the env file
scripts/substrate-kind.sh status   # is it up, did this script create it, and what are its addresses
scripts/substrate-kind.sh env      # print the env file
scripts/substrate-kind.sh atespace team-b   # create another atespace
scripts/substrate-kind.sh image    # rebuild the agent image from this checkout and record its digest
scripts/substrate-kind.sh workerpool        # (re)create the WorkerPool agents run on
scripts/substrate-kind.sh secret   # opt-in: this shell's ANTHROPIC_API_KEY into a Secret in the cluster
scripts/substrate-kind.sh secret-delete     # delete that Secret and its grant again
scripts/substrate-kind.sh secret --dummy    # for kind/004: a Secret of fixed DUMMY values (dad-secrets/dad-dummy), never a real key
scripts/substrate-kind.sh secret-delete --dummy   # delete the dummy Secret (the grant stays while another Secret is in dad-secrets)
scripts/substrate-kind.sh stub     # for kind/004: a stub upstream in dad-stub that logs the credential headers it gets
scripts/substrate-kind.sh stub-delete       # delete the stub, and its namespace once nothing else is in it
scripts/substrate-kind.sh down     # delete the cluster (tools and checkout stay as a cache)
scripts/substrate-kind.sh down --purge      # also delete the tools and the Substrate checkout
scripts/substrate-kind.sh claim    # record a cluster an earlier version of this script created
```

A first `up` takes about three minutes on the dev box (Substrate builds its images from source); a later `up` on a running cluster re-applies the install and is quicker. Then point a running deck at it:

```sh
# Read the env file as data: each value is exported verbatim, never run as shell.
while IFS='=' read -r key value; do
  case "${key}" in DAD_SUBSTRATE_KIND_*) export "${key}=${value}" ;; esac
done < <(scripts/substrate-kind.sh env)
dot-agent-deck substrate set control_api "$DAD_SUBSTRATE_KIND_CONTROL_API"
dot-agent-deck substrate set router "$DAD_SUBSTRATE_KIND_ROUTER"
dot-agent-deck substrate set kubeconfig "$DAD_SUBSTRATE_KIND_KUBECONFIG"
dot-agent-deck substrate set context "$DAD_SUBSTRATE_KIND_CONTEXT"
dot-agent-deck substrate set atespace "$DAD_SUBSTRATE_KIND_ATESPACE"
# The deck's agent image, which up (or image) built and pushed, pinned by its digest.
dot-agent-deck substrate set image "$DAD_SUBSTRATE_KIND_IMAGE"
dot-agent-deck substrate test
```

The KinD-backed tests run the daemon as a deck installed in the cluster instead. A deck's pod mounts what the deck reaches the cluster with (`src/substrate/cluster_deck.rs`), and `scripts/substrate-kind.sh cluster-dir <dir>` writes the same files into a directory: where Substrate is, its CA, a control API token, a router certificate and a Kubernetes token with its CA. Each test writes a directory of its own and starts `daemon serve --cluster` with `DOT_AGENT_DECK_E2E_CLUSTER_DIR` naming it. Only an `e2e` build reads that variable; a shipped build reads the pod's fixed path, `/run/dot-agent-deck/cluster`. The tokens last two hours and the certificate a day, so a directory is not kept between runs.

`substrate/check/003` (`tests/e2e_substrate_check.rs`) runs the connection check that way. The KinD tests run only when `DAD_SUBSTRATE_KIND_KUBECONFIG` names the cluster's kubeconfig, and print `SKIP:` otherwise, or fail as unverified when `DOT_AGENT_DECK_REQUIRE_REAL_E2E` is set:

```sh
DAD_SUBSTRATE_KIND_KUBECONFIG="$PWD/.substrate-kind/kubeconfig-dad-substrate-2662" \
  cargo test-e2e check_003_substrate_test_passes_every_piece_against_kind
```

More KinD tests run an agent in an actor, from the image `up` built:

- `substrate/kind/001` (`tests/e2e_substrate_kind.rs`, lane 1): a shell agent, reached through the router, echoes a typed line, and stopping it deletes its actor. It prints `SKIP:` without the cluster or without `DAD_SUBSTRATE_KIND_IMAGE` in the env file.
- `substrate/kind/004` (`tests/e2e_substrate_kind.rs`, lane 1, PRD #2662 M5a): credentials and network in a real actor, with no real credential. It needs `secret --dummy` and `stub` first. The daemon it starts carries `DOT_AGENT_DECK_E2E_CREDENTIAL_STUB` (e2e builds only), which gives each credential host's egress rule a cleartext twin on the stub's Service for that host (`api-anthropic-com.dad-stub.svc.cluster.local` and so on), so the stub's log shows what the gateway injected; the test reads it with the cluster's `kubectl`. The same variable sends the agent's project clone to the stub (PRD #2662 M5b): `https://github.com/<path>` becomes `http://github-com.<stub>/<path>`, with git's placeholder header set for that address too, and the stub serves a one-commit repository at `fixture.git` over smart HTTP, only to a request that carries the dummy git credential. After a change to the stub, run `stub` again: it replaces the running one.
- `substrate/live/001` (`tests/e2e_substrate_live.rs`, lane 2): Claude Code on Haiku in an actor, driven through the TUI, writes a sentinel file in the actor. It runs `secret` itself and `secret-delete` when it ends, pass or fail, so the key is in the cluster only while the test runs.

```sh
export DAD_SUBSTRATE_KIND_KUBECONFIG="$PWD/.substrate-kind/kubeconfig-dad-substrate-2662"
cargo test-e2e kind_001
DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 cargo test-e2e-live live_001
```

**Rebuild the image after changing the agent host** (`src/agent_host/`, or anything it links): the actor runs the deck binary baked into the image, not the one cargo just built, so `scripts/substrate-kind.sh image` is what puts the change in the cluster. A first build compiles the deck in Docker and takes several minutes. The daemon side (`src/substrate/`, `src/agent_link/`) runs from cargo's build and needs no rebuild.

## What it sets up

| Piece | Value |
| --- | --- |
| Cluster | `dad-substrate-2662` (`DAD_SUBSTRATE_KIND_CLUSTER` overrides it; use a name of your own when another unit's cluster may be running) |
| Substrate | v1.0.1, commit `20778a6dbb01f13024642851bb592bf67c9fec05`, checked out under `.substrate-kind/src` and verified against the tag |
| kind | v0.33.0, the version Substrate v1.0.1's own `hack/tools/kind` pins; downloaded and checksum-verified into `.substrate-kind/bin` |
| kubectl | v1.37.0, the minor of the node image kind v0.33.0 creates; downloaded and checksum-verified into `.substrate-kind/bin` |
| Kubeconfig | `.substrate-kind/kubeconfig-<cluster>`, never `~/.kube/config` |
| Sandbox classes | gVisor only (`--sandbox-classes=gvisor`); the microVM class is out of scope until M7 |
| Router identity | the install allows `spiffe://cluster.local/ns/ate-system/sa/atenet-client`, the identity `kubectl ate` and the deck request |
| Control API | NodePort 30443 on the node's address, plus a NetworkPolicy admitting it from any source (Substrate otherwise admits the control API only from namespaces labelled `ate.dev/api-access=true`) |
| Router | NodePort 30844 on the node's address, to the router's CONNECT-TLS listener |
| Atespace | `dad-kind` (`DAD_SUBSTRATE_ATESPACE` overrides it) |
| Agent image | `localhost:5001/dot-agent-deck-agent`, built from `images/agent/Dockerfile` (the deck binary compiled from this checkout, Claude Code, and the tools an agent uses), recorded by digest as `DAD_SUBSTRATE_KIND_IMAGE` |
| WorkerPool | `dad-workers/dot-agent-deck`: two gVisor workers from the worker image the counter demo leaves behind, each limited to 2 CPU and 3Gi, so one actor of the tests' size (1 CPU, 2Gi) fits on each. It has no `workerSelector` to match: Substrate v1.0.1 schedules a template without one on any worker |
| Anthropic key (opt-in) | `secret` writes the Secret `dad-secrets/anthropic` (key `api-key`) from the shell's `ANTHROPIC_API_KEY` through a pipe, and the credential provider's namespace policy (`ate-system/k8s-credential-provider-namespace-policy`) that lets the atespace resolve it; the env file records only its name, as `DAD_SUBSTRATE_KIND_ANTHROPIC_SECRET`. `secret-delete` removes both, the grant only when its ConfigMap carries the script's `granted-by` annotation, its text is unchanged and no other Secret is left in `dad-secrets` |
| Env file | `.substrate-kind/substrate-kind-<cluster>.env`: the kubeconfig path, context, both addresses, the atespace, the agent image and, while `secret` holds one, the Secret's name; no secret |

`.substrate-kind/` is gitignored and disk-backed. Never move it, or `DAD_SUBSTRATE_KIND_DIR`, to `/tmp` or another tmpfs (CLAUDE.md rule 14); the script refuses a tmpfs. Docker keeps the node image and the local registry's data in its own storage.

## The install friction it works around

The M1 spike hit three things in Substrate's installer, and the script handles each:

- `ate-setup` targets the KinD cluster named `kind` unless told otherwise. The script sets `KIND_CLUSTER_NAME`, which both Substrate's `hack/create-kind-cluster.sh` and `ate-setup` read (it is the environment form of `--kind-cluster-name`).
- With a `docker-container` buildx builder active, `ate-setup`'s pushes to the local registry fail. The script sets `BUILDX_BUILDER=default`.
- The gVisor worker image is built only when a demo is deployed. The script deploys Substrate's counter demo and deletes it again, which leaves `localhost:5001/ateworker-gvisor` in the local registry for the deck's own worker pool.

`ANTHROPIC_API_KEY` is unset for every installer step, so no demo is handed a real key.

## What to know

- **It acts only on a cluster it created.** `up` writes `.substrate-kind/owner-<cluster>` right after it creates a cluster, naming the cluster's node container. `up`, `down` and `atespace` refuse a cluster of that name without a matching record, whether another tool made it or it was deleted and recreated since, rather than installing into it or deleting it; `status` says which it is. A cluster an earlier version of the script created, before it kept records, is adopted with `claim`, which requires the script's env file for that cluster and the `dad-api-nodeport` Service it labels `created-by=dot-agent-deck-substrate-kind`. An `up` interrupted before the record was written leaves a cluster the script refuses: delete it with `kind delete cluster --name <cluster>`.
- **It does not let Substrate's script replace someone else's registry.** Substrate's `hack/create-kind-cluster.sh` deletes and recreates a running `kind-registry` that is not on its port, without checking whose it is. Before creating a cluster, `up` refuses when a `kind-registry` exists that Substrate's script did not label (`created-by=agent-substrate`), or that serves another port than `KIND_REGISTRY_PORT`.

- **The local registry is shared.** Substrate's script names it `kind-registry` on port 5001 (`KIND_REGISTRY_PORT` moves the port when `up` creates a cluster), whatever the cluster is called, so two Substrate KinD clusters on one machine share it. A cluster `up` reuses keeps the port it was created with, read from the cluster's `kube-public/local-registry-hosting` ConfigMap, and the env file names that port; `up` refuses a `KIND_REGISTRY_PORT` naming another port before it changes anything. `down` deletes it only when no KinD cluster is left and this script's `up` created it (`.substrate-kind/owner-registry` names it); a registry that was there before is left alone.
- **The exposure is development-only.** A real cluster's operator decides how the daemon reaches the control API and the router; the NodePorts and the open NetworkPolicy here are for a cluster on the developer's own machine. The control API still requires TLS and a token, and the router a client certificate.
- **What the deck reads through the kubeconfig** (moved from the user page `docs/substrate.md`): the cluster's certificate authority, a token for Substrate's control API, and the router identity that page's "What the router identity reaches" describes.
- **The control API token** is minted through the kubeconfig for Substrate's shared `ate-client` service account, which Substrate's default install makes a bootstrap owner, so it is an editor of every atespace. The deck reports which principal it authenticated as, and says how far that one reaches; a user narrows it with `token_file` (`docs/substrate.md`, "The control API token").
- **Moving the pin** means changing `SUBSTRATE_COMMIT` and `SUBSTRATE_VERSION` in the script, and kind and kubectl with them when Substrate's own pins move, then regenerating the deck's control API client with `scripts/substrate-proto-gen.sh`, which compiles Substrate's `ateapi.proto` with a Rust protobuf compiler (there is no `protoc` on the box) and rewrites `src/substrate/ateapi_v1.rs`. Measure the router's answer again too: the check accepts only the status the pinned router answers its `CONNECT` for a missing actor once it has accepted the identity (`ACCEPTED_STATUS` in `src/substrate/router.rs`, `200` for v1.0.1, measured against this cluster on 2026-12-08), so run `substrate/check/003` against the new version and read its `router` line.
- **A crashed template stays crashed.** When the agent host does not answer its wakeup probe, the template's golden actor fails and `kubectl ate get actor-templates -a dad-kind` shows an error; every actor from that template then fails too. The deck names a template by its image digest and a hash of its spec, so a rebuilt image or a change to the spec gets a fresh template; a crash with neither changed (a worker that was not ready, say) keeps the broken one, so delete it (`kubectl ate delete actor-template <name> -a dad-kind`) before trying again. `kubectl ate` here is `go run ./cmd/kubectl-ate --kubeconfig ../kubeconfig-dad-substrate-2662 --context kind-dad-substrate-2662` from `.substrate-kind/src`.
- **A test that is killed leaves its actor.** Stopping the agent, or the daemon, deletes it; a test interrupted before that leaves an actor named `d<deck id>-p<pane>-<32 hex>`. List them with `kubectl ate get actors -a dad-kind` and delete them by name.

# A KinD cluster with Agent Substrate, for developing the deck's Substrate support

PRD #2662 makes the deck a client of [Agent Substrate](https://github.com/agent-substrate/substrate). `scripts/substrate-kind.sh` gives a developer a local KinD cluster with Substrate installed, pinned to the version the deck is tested against, and the details the deck needs to reach it. Nothing in CI runs it, and the deck never installs Substrate for a user: a user brings a cluster.

**Linux with Docker Engine only.** The script writes the KinD node's address on the `kind` Docker network as the control API's and the router's address, and only Docker Engine on Linux routes that network to the host. Docker Desktop (macOS, and Docker Desktop on Linux or Windows) keeps it inside its own VM, where the deck's daemon cannot reach it, so `up` refuses another OS, and an active Docker engine that is Docker Desktop, is not Linux or is not on a local socket (a `tcp://` or `ssh://` `DOCKER_HOST` or context), before it creates or changes anything. The engine checked is the one the Docker CLI itself resolves (`docker context inspect`), so its own precedence between `DOCKER_HOST`, `DOCKER_CONTEXT` and `docker context use` decides; Docker 29 uses `DOCKER_HOST` whenever it is set. `up` also refuses, before writing the env file, a node address this machine cannot open a connection to.

## Use it

```sh
scripts/substrate-kind.sh up       # create the cluster, install Substrate, expose it, write the env file
scripts/substrate-kind.sh status   # is it up, did this script create it, and what are its addresses
scripts/substrate-kind.sh env      # print the env file
scripts/substrate-kind.sh image    # rebuild the agent and deck images from this checkout and record their digests (cargo xtask images runs this)
scripts/substrate-kind.sh image --e2e    # the same, plus both images from an e2e build, for the tests that start from the stub's repository or install the chart (cargo xtask images --e2e)
scripts/substrate-kind.sh helm     # fetch the pinned helm into .substrate-kind/bin and print its path
scripts/substrate-kind.sh workerpool        # (re)create the WorkerPool agents run on
scripts/substrate-kind.sh secret   # opt-in: this shell's ANTHROPIC_API_KEY into a Secret in the cluster
scripts/substrate-kind.sh secret-delete     # delete that Secret and its grant again
scripts/substrate-kind.sh secret --dummy    # for kind/004 and 062 to 066: a Secret of fixed DUMMY values (dad-secrets/dad-dummy), never a real key
scripts/substrate-kind.sh secret-delete --dummy   # delete the dummy Secret (the grant stays while another Secret is in dad-secrets)
scripts/substrate-kind.sh stub     # for the same tests: a stub upstream in dad-stub that logs the credential headers it gets and gives canned model replies
scripts/substrate-kind.sh stub-delete       # delete the stub, and its namespace once nothing else is in it
scripts/substrate-kind.sh down     # delete the cluster (tools and checkout stay as a cache)
scripts/substrate-kind.sh down --purge      # also delete the tools and the Substrate checkout
```

A first `up` takes about three minutes on the dev box (Substrate builds its images from source); a later `up` on a running cluster re-applies the install and is quicker.

Only a deck installed in a cluster runs agents in Substrate, so to work against this one, run the daemon as such a deck. A deck's pod mounts what the deck reaches the cluster with (`src/substrate/cluster_deck.rs`), and `scripts/substrate-kind.sh cluster-dir <dir>` writes the same files into a directory: where Substrate is, its CA, a control API token, a router certificate and a Kubernetes token with its CA. `DOT_AGENT_DECK_E2E_CLUSTER_DIR` points `daemon serve --cluster` at it. Only an `e2e` build reads that variable; a shipped build reads the pod's fixed path, `/run/dot-agent-deck/cluster`. The tokens last two hours and the certificate a day, so a directory is not kept between runs; each KinD test writes its own.

```sh
scripts/substrate-kind.sh cluster-dir .substrate-kind/deck
export DOT_AGENT_DECK_E2E_CLUSTER_DIR="$PWD/.substrate-kind/deck"
target/debug/dot-agent-deck daemon serve --cluster   # built with --features e2e, in a sandbox of its own
# cluster-dir wrote the agent image up (or image) built, pinned by its digest, as agent_image.
dot-agent-deck substrate test
```

`substrate/check/003` (`tests/e2e_substrate_check.rs`) runs the connection check that way. The KinD tests run only when `DAD_SUBSTRATE_KIND_KUBECONFIG` names the cluster's kubeconfig, and print `SKIP:` otherwise, or fail as unverified when `DOT_AGENT_DECK_REQUIRE_REAL_E2E` is set:

```sh
DAD_SUBSTRATE_KIND_KUBECONFIG="$PWD/.substrate-kind/kubeconfig-dad-substrate-2662" \
  cargo test-e2e check_003_substrate_test_passes_every_piece_against_kind
```

More KinD tests run an agent in an actor, from the image `up` built:

- `substrate/kind/001` (`tests/e2e_substrate_kind.rs`, lane 1): a shell agent, reached through the router, echoes a typed line, and stopping it deletes its actor. It prints `SKIP:` without the cluster or without `DAD_SUBSTRATE_KIND_IMAGE` in the env file.
- `substrate/kind/004` (`tests/e2e_substrate_kind.rs`, lane 1, PRD #2662 M5a): credentials and network in a real actor, with no real credential. It needs `image --e2e`, `secret --dummy` and `stub` first, and so do the others in that file that start from the stub's repository (`030`, `036`, `037`, `038`). The daemon it starts carries `DOT_AGENT_DECK_E2E_CREDENTIAL_STUB` (e2e builds only), which gives each egress rule for one host (a wildcard has none) a cleartext twin on the stub's Service for that host (`api-anthropic-com.dad-stub.svc.cluster.local` and so on), so the stub's log shows what the gateway injected; the test reads it with the cluster's `kubectl`. The same variable sends the agent's project clone to the stub (PRD #2662 M5b): `https://github.com/<path>` becomes `http://github-com.<stub>/<path>`, with git's placeholder header set for that address too, and the stub serves a one-commit repository at `fixture.git` over smart HTTP, only to a request that carries the dummy git credential. After a change to the stub, run `stub` again: it replaces the running one.
- `substrate/kind/062` to `066` (`tests/e2e_substrate_kind.rs`, lane 1, PRD #2662 M7): Claude Code, Codex, OpenCode, Pi and Antigravity, the real program from the image each time, take two tasks by themselves and sleep after each. A request whose path goes through `/model/` gets a canned reply from the stub (`scripts/substrate-stub-model.js`), so a turn ends without a model. They need `image --e2e`, `secret --dummy` and `stub` as `004` does, and fail without them once there is a cluster. Run them with `--no-capture` to see which hosts each agent had blocked, which is what `egress::background_hosts` is checked against, and for `063` what Codex's command sandbox did inside gVisor.
- `substrate/live/001` (`tests/e2e_substrate_live.rs`, lane 2): Claude Code on Haiku in an actor, driven through the TUI, writes a sentinel file in the actor. It runs `secret` itself and `secret-delete` when it ends, pass or fail, so the key is in the cluster only while the test runs.

```sh
export DAD_SUBSTRATE_KIND_KUBECONFIG="$PWD/.substrate-kind/kubeconfig-dad-substrate-2662"
cargo test-e2e kind_001
DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 cargo test-e2e-live live_001
```

**Rebuild the image after changing the agent host** (`src/agent_host/`, or anything it links): the actor runs the deck binary baked into the image, not the one cargo just built, so `scripts/substrate-kind.sh image` is what puts the change in the cluster. A first build compiles the deck in Docker and takes several minutes. The daemon side (`src/substrate/`, `src/agent_link/`) runs from cargo's build and needs no rebuild.

## Install a deck in the cluster with the chart

`charts/dot-agent-deck` installs a deck in a namespace; `dot-agent-deck cluster-deck prepare` creates what it needs first (the namespace and its `ate.dev/api-access=true` label, the link's two key Secrets, and the values file), and `cluster-deck owner-commands` prints the Substrate owner's step. Against this cluster, with the images `image` built:

```sh
export KUBECONFIG="$PWD/.substrate-kind/kubeconfig-dad-substrate-2662"
CTX=kind-dad-substrate-2662
target/debug/dot-agent-deck cluster-deck prepare --context "$CTX" --namespace team-a --name team-deck \
  --cpu 1 --memory 2Gi --values-file .substrate-kind/team-deck.yaml --chart charts/dot-agent-deck \
  --allow-unknown-substrate-version   # this cluster's Substrate is built from source, so its image names no version
# Run the helm command it prints, adding the images: -f .substrate-kind/images-dad-substrate-2662.yaml
target/debug/dot-agent-deck cluster-deck owner-commands --context "$CTX" --namespace team-a --name team-deck
# Run the commands it prints (kubectl ate is .substrate-kind/bin/kubectl-ate; put .substrate-kind/bin on PATH).
```

The chart renders a ServiceAccount, the install ConfigMap and a one-replica StatefulSet, and nothing else; `tests/chart_render.rs` (`substrate/install/007`, `substrate/install/008`) holds it to that list.

`tests/e2e_substrate_kind_install.rs` runs this install itself, from a fresh namespace each time, and opens the deck from the host: `substrate/kind/031` (the whole first install, then an agent started through `connect` in a PTY), `substrate/kind/033` (a killed `kubectl port-forward`, and a deck pod deleted right after a typed line and a started deck command, checked with the agent's own counts; in the recorded runs the command had finished before the pod went), `substrate/kind/042` (a tcpdump sidecar on the pod's loopback sees only TLS, read by reassembling each TCP stream between two fence connections), `substrate/kind/046` (two decks in one namespace, told apart by `remote list --discover`, `cluster-deck check`, `cluster-deck verify` and `remote test`), `substrate/kind/050` (certificate-request grants in `ate-system` and the deck's namespace warn by name) and `substrate/kind/053` (`cluster-deck verify` passes a Helm install and the chart's plain render applied with `kubectl`). The second deck of `046` and `053` gets no owner step, so it adds nothing to the two shared objects. The desktop crate's `substrate/kind/032` (`desktop/src-tauri/src/cluster_kind_tests.rs`) installs a deck the same way, including the same support file by path, and drives the desktop backend's own lease and start and stop actions; it needs the root binary built (`cargo build --bin dot-agent-deck`) and runs with `cargo nextest run -p dot-agent-deck-desktop -E 'test(kind_032)'` and `DAD_SUBSTRATE_KIND_KUBECONFIG` set. They need `image --e2e`, `secret --dummy` and `stub`: the deck runs the e2e deck image (`DAD_SUBSTRATE_KIND_DECK_E2E_IMAGE`, built with debug assertions on, as an e2e build must be), and the test sets `DOT_AGENT_DECK_E2E_CREDENTIAL_STUB` on its StatefulSet so the agents clone the stub's repository. Step 4's `kubectl edit` gets a scripted `KUBE_EDITOR`. Each test writes a cleanup script, `.substrate-kind/cleanup/cluster-install-<namespace>.sh` (its body is `tests/support/cluster_install_cleanup.sh`), before its first change and runs it at the end: it uninstalls the deck, deletes its actors, templates and atespace, takes out of the router's allow-list and the credential provider's namespace policy exactly what the install added to them, waits for the router's rollout and restarts the provider, and deletes the namespace. The install records what it added beside the script: `<script>.router-entry` holds the router argument, written before the owner's command that adds it, and `<script>.policy-entry` the policy entry's bytes, written by the scripted editor as it inserts them. The script removes every copy of that argument, and that entry byte for byte when it is a whole entry (the policy ends after it, or the next line starts another entry at the same indent), under a JSON-patch `test` of the value it read; when the router names the deck's ID in any other form, or the policy does not hold the recorded bytes as they were written (reformatted by someone, say) or holds them as only the start of an entry (one extended since the install), it changes nothing and fails, saying what to take out by hand, then delete the record and run it again. It never parses the policy. The test runs the script with `CLEANUP_ASK=1`: before each change to the policy, the script writes the policy before and after it to `<script>.policy-plan`, names that file on its standard output and waits for the test's answer on its standard input. The test checks it with `yaml-rust2`, through the product's own reader of the grants, and answers `ok` only when the change takes out nothing but the deck's atespace's entries and leaves that atespace no grant; otherwise the script makes no change and fails. After the script succeeds, the test reads the policy and the router's arguments, and fails when a grant for the deck's atespace or the deck's SPIFFE ID is left. Its `kubectl` calls carry the script's `--request-timeout=60s` and are killed after six minutes. A run by hand does the byte removal only, not the YAML check. A read that fails counts as a failure, never as absence. A change whose rollout wait or restart failed is recorded in a file beside the script (`<script>.router-pending`, `<script>.policy-pending`), so running the script again finishes it even though the grant is already gone. The script is deleted once it succeeds; a cleanup that failed fails the test and leaves the script behind, as a run nextest killed does: run it by hand. The router's allow-list and the provider's policy are shared by every deck on the cluster, and other worktrees may run these tests against the same cluster with state directories of their own, so the install's owner step and the cleanup's change to those two objects hold one lock per user and cluster, `/var/tmp/dad-substrate-kind-<uid>/<context>.lock`, whose directory both create with mode 0700 when it is missing and refuse when it is a symbolic link, another user's or writable by others, and whose file neither opens through a symbolic link nor waits on as a FIFO (both open it non-blocking, refuse anything but a file of the user's, and lock the descriptor they checked; the script's lock is held by a `python3` process for as long as the script reads from it); each cleanup change carries a JSON-patch `test` of the exact value it read, reading again on a conflict (five times, then it fails). `scripts/substrate-kind.sh secret` and `secret-delete` do not take that lock: do not run them while install tests run. `substrate/kind/034` checks the script against stand-in commands, with no cluster, and `substrate/kind/035` the lock's checks. kind/042 builds `localhost:5001/dad-loopback-capture` (pinned alpine plus tcpdump) with the host's Docker, which needs network access for `apk`.

## What it sets up

| Piece | Value |
| --- | --- |
| Cluster | `dad-substrate-2662` (`DAD_SUBSTRATE_KIND_CLUSTER` overrides it; use a name of your own when another unit's cluster may be running) |
| Substrate | v1.0.1, commit `20778a6dbb01f13024642851bb592bf67c9fec05`, checked out under `.substrate-kind/src` and verified against the tag |
| kind | v0.33.0, the version Substrate v1.0.1's own `hack/tools/kind` pins; downloaded and checksum-verified into `.substrate-kind/bin` |
| kubectl | v1.37.0, the minor of the node image kind v0.33.0 creates; downloaded and checksum-verified into `.substrate-kind/bin` |
| Kubeconfig | `.substrate-kind/kubeconfig-<cluster>`, never `~/.kube/config` |
| Sandbox classes | gVisor only (`--sandbox-classes=gvisor`). The microVM class is not set up or tested here: it would not let an agent run Docker or KinD, because Substrate v1.0.1 runs a container engine in neither class ([agent-substrate/substrate#4033](https://github.com/agent-substrate/substrate/issues/4033); read there, not measured) |
| Router identity | the install allows `spiffe://cluster.local/ns/ate-system/sa/atenet-client`, the identity `kubectl ate` requests and `cluster-dir` writes |
| Control API | NodePort 30443 on the node's address, plus a NetworkPolicy admitting it from any source (Substrate otherwise admits the control API only from namespaces labelled `ate.dev/api-access=true`) |
| Router | NodePort 30844 on the node's address, to the router's CONNECT-TLS listener |
| Atespace | `dad-kind` (`DAD_SUBSTRATE_ATESPACE` overrides it) |
| Agent image | `localhost:5001/dot-agent-deck-agent`, built from `images/Dockerfile` (target `agent`): the deck binary compiled from this checkout, Claude Code, Codex, OpenCode and Pi, and the tools an agent uses. Recorded by digest as `DAD_SUBSTRATE_KIND_IMAGE`, and written by `cluster-dir` as the install file's `agent_image` with a default size of 1 CPU and 2Gi. `image --e2e` also builds it from an e2e build, recorded as `DAD_SUBSTRATE_KIND_AGENT_E2E_IMAGE`: the stub serves its repository over plain HTTP, which the agent host refuses in any other build. `images/Dockerfile.antigravity` adds Antigravity to that one, which the published image leaves out; the image before that step is recorded as `DAD_SUBSTRATE_KIND_AGENT_E2E_PLAIN_IMAGE`, for the test of a role with an image of its own |
| Deck image | `localhost:5001/dot-agent-deck-deck`, built from the same `images/Dockerfile` (target `deck`, on a distroless non-root base): the deck binary alone. Recorded by digest as `DAD_SUBSTRATE_KIND_DECK_IMAGE`; `image` also writes both digests as chart values to `.substrate-kind/images-<cluster>.yaml` |
| helm | v4.3.3, downloaded and checksum-verified into `.substrate-kind/bin`; `tests/chart_render.rs` renders the chart with it, and CI's `test` job fetches it with `scripts/substrate-kind.sh helm` |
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

- **It acts only on a cluster it created.** `up` writes `.substrate-kind/owner-<cluster>` right after it creates a cluster, naming the cluster's node container. `up` and `down` refuse a cluster of that name without a matching record, whether another tool made it or it was deleted and recreated since, rather than installing into it or deleting it; `status` says which it is. An `up` interrupted before the record was written leaves a cluster the script refuses: delete it with `kind delete cluster --name <cluster>`.
- **It does not let Substrate's script replace someone else's registry.** Substrate's `hack/create-kind-cluster.sh` deletes and recreates a running `kind-registry` that is not on its port, without checking whose it is. Before creating a cluster, `up` refuses when a `kind-registry` exists that Substrate's script did not label (`created-by=agent-substrate`), or that serves another port than `KIND_REGISTRY_PORT`.
- **The local registry is shared.** Substrate's script names it `kind-registry` on port 5001 (`KIND_REGISTRY_PORT` moves the port when `up` creates a cluster), whatever the cluster is called, so two Substrate KinD clusters on one machine share it. A cluster `up` reuses keeps the port it was created with, read from the cluster's `kube-public/local-registry-hosting` ConfigMap, and the env file names that port; `up` refuses a `KIND_REGISTRY_PORT` naming another port before it changes anything. `down` deletes it only when no KinD cluster is left and this script's `up` created it (`.substrate-kind/owner-registry` names it); a registry that was there before is left alone.
- **The exposure is development-only.** A real cluster's operator decides how the daemon reaches the control API and the router; the NodePorts and the open NetworkPolicy here are for a cluster on the developer's own machine. The control API still requires TLS and a token, and the router a client certificate.
- **The control API token** `cluster-dir` writes is for Substrate's shared `ate-client` service account, which Substrate's default install makes a bootstrap owner, so it is an editor of every atespace.
- **Moving the pin** means changing `SUBSTRATE_COMMIT` and `SUBSTRATE_VERSION` in the script, and kind and kubectl with them when Substrate's own pins move, then regenerating the deck's control API client with `scripts/substrate-proto-gen.sh`, which compiles Substrate's `ateapi.proto` with a Rust protobuf compiler (there is no `protoc` on the box) and rewrites `src/substrate/ateapi_v1.rs`. Measure the router's answer again too: the check accepts only the status the pinned router answers its `CONNECT` for a missing actor once it has accepted the identity (`ACCEPTED_STATUS` in `src/substrate/router.rs`, `200` for v1.0.1, measured against this cluster on 2026-12-08), so run `substrate/check/003` against the new version and read its `router` line.
- **A template whose warm-up failed stays without one, and agents still start from it.** Substrate warms a template up once, in a golden actor. When that fails, because the image could not be fetched or the agent host did not answer its wakeup probe, `kubectl ate get actor-templates -a dad-kind` shows `ERROR` and Substrate (v1.0.1) does not try again. An actor made from the template then boots from the image instead of from a snapshot, so it starts once the cause is gone: `substrate/kind/068` starts an agent from such a template after its image was pushed. While the cause is still there, each start fails with its own reason. The deck names a template by its image digest and a hash of its spec, so a rebuilt image gets a fresh template, and its hourly look deletes a failed one that no sandbox uses ([`agent-link.md`](agent-link.md#the-hourly-look-srcsubstratetidyrs)). To have one warmed up at once, delete it yourself (`kubectl ate delete actor-template <name> -a dad-kind`) and start an agent. `kubectl ate` here is `go run ./cmd/kubectl-ate --kubeconfig ../kubeconfig-dad-substrate-2662 --context kind-dad-substrate-2662` from `.substrate-kind/src`.
- **A test that is killed leaves its actor.** Closing the agent deletes its actor; stopping the daemon does not, because a cluster deck's agents outlive its daemon, so a test closes the agents it started. A test interrupted before that, or one that only stops its daemon, leaves an actor named `d<deck id>-p<pane>-<32 hex>`. List them with `kubectl ate get actors -a dad-kind` and delete them by name.

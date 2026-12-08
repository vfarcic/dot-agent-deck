# A KinD cluster with Agent Substrate, for developing the deck's Substrate support

PRD #2662 makes the deck a client of [Agent Substrate](https://github.com/agent-substrate/substrate). `scripts/substrate-kind.sh` gives a developer a local KinD cluster with Substrate installed, pinned to the version the deck is tested against, and the details the deck needs to reach it. Nothing in CI runs it, and the deck never installs Substrate for a user: a user brings a cluster.

## Use it

```sh
scripts/substrate-kind.sh up       # create the cluster, install Substrate, expose it, write the env file
scripts/substrate-kind.sh status   # is it up, and what are its addresses
scripts/substrate-kind.sh env      # print the env file
scripts/substrate-kind.sh atespace team-b   # create another atespace
scripts/substrate-kind.sh down     # delete the cluster (tools and checkout stay as a cache)
scripts/substrate-kind.sh down --purge      # also delete the tools and the Substrate checkout
```

A first `up` takes about three minutes on the dev box (Substrate builds its images from source); a later `up` on a running cluster re-applies the install and is quicker. Then point a running deck at it:

```sh
eval "$(scripts/substrate-kind.sh env | sed 's/^/export /')"
dot-agent-deck substrate set control_api "$DAD_SUBSTRATE_KIND_CONTROL_API"
dot-agent-deck substrate set router "$DAD_SUBSTRATE_KIND_ROUTER"
dot-agent-deck substrate set kubeconfig "$DAD_SUBSTRATE_KIND_KUBECONFIG"
dot-agent-deck substrate set context "$DAD_SUBSTRATE_KIND_CONTEXT"
dot-agent-deck substrate set atespace "$DAD_SUBSTRATE_KIND_ATESPACE"
dot-agent-deck substrate set image localhost:5001/<an image>
dot-agent-deck substrate test
```

The KinD-backed test, `substrate/check/003` (`tests/e2e_substrate_check.rs`), does the same against an isolated daemon. It runs only when `DAD_SUBSTRATE_KIND_KUBECONFIG` names the cluster's kubeconfig, and prints `SKIP:` otherwise:

```sh
DAD_SUBSTRATE_KIND_KUBECONFIG="$PWD/.substrate-kind/kubeconfig-dad-substrate-2662" \
  cargo test-e2e check_003_substrate_test_passes_every_piece_against_kind
```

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
| Env file | `.substrate-kind/substrate-kind-<cluster>.env`: the kubeconfig path, context, both addresses and the atespace; no secret |

`.substrate-kind/` is gitignored and disk-backed. Never move it, or `DAD_SUBSTRATE_KIND_DIR`, to `/tmp` or another tmpfs (CLAUDE.md rule 14); the script refuses a tmpfs. Docker keeps the node image and the local registry's data in its own storage.

## The install friction it works around

The M1 spike hit three things in Substrate's installer, and the script handles each:

- `ate-setup` targets the KinD cluster named `kind` unless told otherwise. The script sets `KIND_CLUSTER_NAME`, which both Substrate's `hack/create-kind-cluster.sh` and `ate-setup` read (it is the environment form of `--kind-cluster-name`).
- With a `docker-container` buildx builder active, `ate-setup`'s pushes to the local registry fail. The script sets `BUILDX_BUILDER=default`.
- The gVisor worker image is built only when a demo is deployed. The script deploys Substrate's counter demo and deletes it again, which leaves `localhost:5001/ateworker-gvisor` in the local registry for the deck's own worker pool.

`ANTHROPIC_API_KEY` is unset for every installer step, so no demo is handed a real key.

## What to know

- **The local registry is shared.** Substrate's script names it `kind-registry` on port 5001 (`KIND_REGISTRY_PORT` moves the port), whatever the cluster is called, so two Substrate KinD clusters on one machine share it. `down` deletes it only when no KinD cluster is left and Substrate's script created it.
- **The exposure is development-only.** A real cluster's operator decides how the daemon reaches the control API and the router; the NodePorts and the open NetworkPolicy here are for a cluster on the developer's own machine. The control API still requires TLS and a token, and the router a client certificate.
- **The control API token** is minted through the kubeconfig for Substrate's shared `ate-client` service account, which this install makes a bootstrap owner, so it is an editor of every atespace. The deck reports which principal it authenticated as.
- **Moving the pin** means changing `SUBSTRATE_COMMIT` and `SUBSTRATE_VERSION` in the script, and kind and kubectl with them when Substrate's own pins move, then regenerating the deck's control API client with `scripts/substrate-proto-gen.sh`, which compiles Substrate's `ateapi.proto` with a Rust protobuf compiler (there is no `protoc` on the box) and rewrites `src/substrate/ateapi_v1.rs`.

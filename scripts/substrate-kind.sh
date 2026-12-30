#!/usr/bin/env bash
#
# A local KinD cluster with Agent Substrate on it, pinned to the version the
# deck is tested against (PRD #2662). Developer tooling only: nothing in CI
# runs it, and the deck never installs Substrate for a user.
#
# Usage: scripts/substrate-kind.sh up|down [--purge]|status|env
#                                   |image [--e2e]|workerpool|secret [--dummy]
#                                   |secret-delete [--dummy]|stub|stub-delete
#                                   |cluster-dir <dir>|helm
#
#   up        create the cluster (unless this script created it already),
#             install Substrate with its own installer, build the gVisor worker
#             image, expose the control API and the router to this machine,
#             create the test atespace, and write the env file the deck's
#             KinD-backed test reads
#   down      delete the cluster, its kubeconfig and env file (the downloaded
#             tools and the Substrate checkout stay, as a cache; --purge
#             removes them too)
#   status    say whether the cluster exists, whether this script created it,
#             and print the env file
#   env       print the env file
#   image [--e2e]
#             build the deck's two images from images/Dockerfile: the one an
#             agent runs in (target agent) and the deck's daemon (target
#             deck), push both to the local registry, record their digests in
#             the env file (DAD_SUBSTRATE_KIND_IMAGE, DAD_SUBSTRATE_KIND_DECK_IMAGE)
#             and write them as the chart's images values
#             (images-<cluster>.yaml beside the env file, for helm's -f);
#             up runs it too, and so does `cargo xtask images`. With --e2e
#             it also builds both from an e2e build (DAD_FEATURES=e2e), for
#             the KinD tests: the deck's for those that install the chart, and
#             the agent's for those that start from the stub's repository,
#             which is served over plain HTTP. They are recorded as
#             DAD_SUBSTRATE_KIND_DECK_E2E_IMAGE and
#             DAD_SUBSTRATE_KIND_AGENT_E2E_IMAGE, and the agent's before
#             Antigravity is added, which a role with an image of its own
#             runs, as DAD_SUBSTRATE_KIND_AGENT_E2E_PLAIN_IMAGE; the chart's
#             images values keep the ordinary images
#   helm      download the pinned helm into the tools directory and print its
#             path (needs only curl and tar; no cluster): the chart's render
#             test runs it, in CI too
#   workerpool
#             create the WorkerPool the deck's agents run on (namespace
#             dad-workers, sized for an agent), from the gVisor worker image
#             up leaves in the local registry; up runs it too
#   secret    opt-in, for the real-agent test only: put this shell's
#             ANTHROPIC_API_KEY into a Secret in the cluster (dad-secrets/
#             anthropic, key api-key), let the test atespace resolve it, and
#             record its name (never its value) in the env file
#             (DAD_SUBSTRATE_KIND_ANTHROPIC_SECRET); the key is piped, never
#             put on a command line, in a file or in a log
#   secret --dummy
#             for the credential tests (substrate/kind/004 and 005): a Secret
#             of fixed DUMMY values, never a real credential
#             (dad-secrets/dad-dummy, keys anthropic, openai, basic, token,
#             claude-token and gemini), the same grant, and
#             its name in the env file (DAD_SUBSTRATE_KIND_DUMMY_SECRET)
#   stub      for the same test: an in-cluster stub upstream (namespace
#             dad-stub) that logs the credential headers each request
#             carries and answers 401, except for a one-commit git repository
#             (fixture.git) it serves to the dummy git credential and, on a
#             path through /model/, a canned model reply
#             (scripts/substrate-stub-model.js), with one Service per
#             credential host (api-anthropic-com, api-openai-com, github-com,
#             api-github-com, generativelanguage-googleapis-com, …),
#             run from the agent image; its DNS suffix goes in the env file
#             (DAD_SUBSTRATE_KIND_STUB). stub-delete removes it
#   cluster-dir <dir>
#             write into <dir> the files a deck installed in the cluster gets
#             from its pod's mounts (src/substrate/cluster_deck.rs): where
#             Substrate is, Substrate's CA, a control API token, a router
#             certificate, and a Kubernetes token with its CA. A daemon of an
#             e2e build started with `--cluster` reads them from there
#             (DOT_AGENT_DECK_E2E_CLUSTER_DIR), so the KinD tests run cluster
#             mode outside a pod, each with a directory of its own. The
#             tokens last two hours and the certificate a day. They stand for
#             this development cluster's ate-client and atenet-client service
#             accounts; ate-client is also let read the credential provider's
#             policy
#   secret-delete [--dummy]
#             delete that Secret (with --dummy, the dummy one), the atespace's grant and the namespace
#             again — only what secret created, and the grant only while
#             the policy still reads exactly what secret wrote, is annotated
#             as written by it, and no other Secret is left in the namespace;
#             a secret that fails part way undoes what it changed itself
#
# Platform: Linux with Docker Engine only. The deck reaches the control API
# and the router at the KinD node's address on the kind network, which Docker
# Engine on Linux routes to the host; Docker Desktop (macOS, and Docker
# Desktop on Linux or Windows) keeps that network inside its own VM. `up`
# refuses another OS, and a Docker engine that is Docker Desktop or
# is not on this machine, before it creates or changes anything; it also
# refuses, before writing the env file, a node address this machine cannot
# reach.
#
# Ownership: up records the cluster it creates (its node container's id) in
# owner-<cluster> beside the kubeconfig, and up and down act only on a cluster
# whose node matches that record; a cluster of the same name that this script
# did not create, or that was replaced since, is refused, never adopted or
# deleted. The local registry is deleted only when this script's up created
# it (owner-registry). Before creating a cluster, up refuses to let
# Substrate's script replace a kind-registry container it did not create or
# that serves another port.
#
# Configured through the environment:
#   DAD_SUBSTRATE_KIND_CLUSTER   cluster name (default: dad-substrate-2662)
#   DAD_SUBSTRATE_KIND_DIR       where tools, the Substrate checkout, the
#                                kubeconfig and the env file live (default:
#                                <checkout>/.substrate-kind, gitignored). Must
#                                be disk-backed: never /tmp or a tmpfs
#                                (CLAUDE.md rule 14).
#   DAD_SUBSTRATE_ATESPACE       the atespace `up` creates (default: dad-kind)
#   KIND_REGISTRY_PORT           the local registry's port when up creates a
#                                cluster (default: 5001). A cluster up reuses
#                                keeps the port it was created with, and up
#                                refuses a KIND_REGISTRY_PORT naming another.
#
# Requirements on this machine: docker, go (Substrate's installer builds its
# images from source with ko), git and curl. kind and kubectl are downloaded,
# pinned and checksum-verified into the tools directory; nothing is installed
# system-wide and ~/.kube/config is never touched.
#
# docs/develop/substrate-kind.md has the walkthrough.

set -o errexit -o nounset -o pipefail

# --- pins -----------------------------------------------------------------
SUBSTRATE_REPO="https://github.com/agent-substrate/substrate"
SUBSTRATE_VERSION="v1.0.1"
SUBSTRATE_COMMIT="20778a6dbb01f13024642851bb592bf67c9fec05"
# kind: the version Substrate v1.0.1's own hack/tools/kind pins, so the binary
# this script uses and the one Substrate's create-kind-cluster.sh runs agree.
KIND_VERSION="v0.33.0"
# kubectl: the minor of the node image kind v0.33.0 creates (v1.37.0).
KUBECTL_VERSION="v1.37.0"
# helm: what installs the deck's chart (charts/dot-agent-deck), and what its
# render test runs.
HELM_VERSION="v4.3.3"

kind_sha256() {
  case "$1" in
    linux-amd64) echo aee6151561422756b764a4ae28e7f44cda5af5a9eead3cc9985112b1de8d8e0d ;;
    linux-arm64) echo 20022bee6cfcd5086cb7234d218e3454e6090022f2a8f55d1fa7fcf42c3867a2 ;;
    *) return 1 ;;
  esac
}

# The release archive's checksum (get.helm.sh publishes one per archive).
helm_sha256() {
  case "$1" in
    linux-amd64) echo 6cdf79e68da335e67f615c89c9ff090ff4733dbfef5ee8fd5f93ffbdd7460656 ;;
    linux-arm64) echo 4df87b2eb63600185b960efb3eb16524e4cc50a0165555943639fae4ca462637 ;;
    *) return 1 ;;
  esac
}

kubectl_sha256() {
  case "$1" in
    linux-amd64) echo 6129359f4e1f3848a5572ccb0b26cf28b8ca08cef38c95a765b2f64a2c961a2f ;;
    linux-arm64) echo 922df28df248cc00a9e025f947704f1d1482de64ece54cfe57e61f19eaf1eef3 ;;
    *) return 1 ;;
  esac
}

# The NodePorts the control API and the router's CONNECT-TLS listener are
# exposed on. Each KinD cluster has its own node address, so two clusters do
# not collide on them.
API_NODE_PORT=30443
ROUTER_NODE_PORT=30844
# The router identity a deck presents. The install
# allows exactly this SPIFFE ID at the router (`kubectl ate` uses the same).
INGRESS_SPIFFE_ID="spiffe://cluster.local/ns/ate-system/sa/atenet-client"

# --- settings -------------------------------------------------------------
CHECKOUT="$(cd "$(dirname "$0")/.." && pwd)"
CLUSTER="${DAD_SUBSTRATE_KIND_CLUSTER:-dad-substrate-2662}"
DIR="${DAD_SUBSTRATE_KIND_DIR:-${CHECKOUT}/.substrate-kind}"
ATESPACE="${DAD_SUBSTRATE_ATESPACE:-dad-kind}"
BIN="${DIR}/bin"
SRC="${DIR}/src"
export KUBECONFIG="${DIR}/kubeconfig-${CLUSTER}"
ENV_FILE="${DIR}/substrate-kind-${CLUSTER}.env"
OWNER_FILE="${DIR}/owner-${CLUSTER}"
REGISTRY_OWNER_FILE="${DIR}/owner-registry"
REGISTRY="kind-registry"
# Until up reads the port an existing cluster was created with
# (cluster_registry_port), which wins over this default.
REGISTRY_PORT="${KIND_REGISTRY_PORT:-5001}"
CONTEXT="kind-${CLUSTER}"

log() { printf '[substrate-kind] %s\n' "$*" >&2; }
die() { printf '[substrate-kind] error: %s\n' "$*" >&2; exit 1; }

# Linux only (see "Platform" above): elsewhere the node address this script
# writes is not reachable from the machine the deck's daemon runs on.
refuse_non_linux() {
  [[ "$(uname -s)" == "Linux" ]] ||
    die "this script supports Linux with Docker Engine only, not $(uname -s): Docker Desktop keeps the kind network, and the node address the deck would be given, inside its own VM, where the deck cannot reach the control API or the router (docs/develop/substrate-kind.md)"
}

# Docker Engine on this machine only (see "Platform" above), checked before
# anything is created: Docker Desktop for Linux passes the OS check, but keeps
# the kind network inside its VM, and a remote engine (a tcp:// or ssh://
# DOCKER_HOST or context) puts the node on another machine.
refuse_unsupported_docker() {
  command -v docker >/dev/null 2>&1 || die "docker is required and not on PATH"
  local os ostype endpoint
  os="$(docker info --format '{{.OperatingSystem}}' 2>/dev/null)" ||
    die "cannot reach the Docker engine (docker info failed); start Docker Engine, then run this again"
  ostype="$(docker info --format '{{.OSType}}' 2>/dev/null || true)"
  case "${os}" in
    *"Docker Desktop"*)
      die "the active Docker engine is Docker Desktop (${os}), which keeps the kind network, and the node address the deck would be given, inside its own VM; switch to a local Docker Engine (docker context use default) and run this again (docs/develop/substrate-kind.md)" ;;
  esac
  [[ "${ostype}" == "linux" ]] ||
    die "the active Docker engine runs ${ostype:-an unknown OS}, not Linux; this script needs a local Docker Engine on Linux (docs/develop/substrate-kind.md)"
  # The endpoint of the context the Docker CLI resolves itself, so its own
  # precedence between DOCKER_HOST, DOCKER_CONTEXT and `docker context use`
  # decides which engine is checked, and that is the engine up would change. (Docker 29 resolves the default context from DOCKER_HOST
  # whenever DOCKER_HOST is set, whatever DOCKER_CONTEXT names.)
  endpoint="$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null || true)"
  case "${endpoint}" in
    unix://*) ;;
    *)
      die "the active Docker engine is at ${endpoint:-an unknown endpoint}, not a local socket; the KinD node would run on another machine, whose kind network the deck cannot reach. Use a local Docker Engine (docker context use default, or unset DOCKER_HOST) and run this again" ;;
  esac
}

# Whether this machine can open a TCP connection to $1:$2, trying for up to
# ten seconds while a NodePort comes up.
reachable() {
  local try
  for try in 1 2 3 4 5 6 7 8 9 10; do
    if timeout 2 bash -c "exec 3<>/dev/tcp/$1/$2" 2>/dev/null; then
      return 0
    fi
    [[ "${try}" == 10 ]] || sleep 1
  done
  return 1
}

platform() {
  local os arch
  os="$(uname -s | tr '[:upper:]' '[:lower:]')"
  case "$(uname -m)" in
    x86_64 | amd64) arch=amd64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) die "unsupported architecture $(uname -m)" ;;
  esac
  echo "${os}-${arch}"
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

refuse_tmpfs() {
  mkdir -p "${DIR}"
  local fstype
  fstype="$(df -P -T "${DIR}" 2>/dev/null | awk 'NR==2 {print $2}' || true)"
  case "${fstype}" in
    tmpfs | ramfs) die "${DIR} is on ${fstype}; put DAD_SUBSTRATE_KIND_DIR on a disk-backed path (CLAUDE.md rule 14)" ;;
  esac
}

# Download $2 to $1 unless it is already there with checksum $3.
fetch_pinned() {
  local dest="$1" url="$2" want="$3"
  if [[ -x "${dest}" ]] && [[ "$(sha256_of "${dest}")" == "${want}" ]]; then
    return 0
  fi
  log "downloading $(basename "${dest}") from ${url}"
  local tmp="${dest}.download"
  curl -fsSL --retry 3 -o "${tmp}" "${url}"
  local got
  got="$(sha256_of "${tmp}")"
  if [[ "${got}" != "${want}" ]]; then
    rm -f "${tmp}"
    die "checksum mismatch for ${url}: got ${got}, want ${want}"
  fi
  chmod +x "${tmp}"
  mv "${tmp}" "${dest}"
}

# helm, from its release archive: the archive is checked against its pinned
# checksum, and a stamp beside the binary records which archive it came from,
# so a binary from another version or archive is fetched again.
fetch_helm() {
  local p want stamp tmp got
  p="$(platform)"
  want="$(helm_sha256 "${p}")" || die "no pinned helm for ${p}"
  stamp="${HELM_VERSION} ${want}"
  mkdir -p "${BIN}"
  if [[ -x "${BIN}/helm" && "$(cat "${BIN}/helm.stamp" 2>/dev/null)" == "${stamp}" ]]; then
    return 0
  fi
  command -v tar >/dev/null 2>&1 || die "tar is required and not on PATH"
  tmp="$(mktemp -d "${BIN}/.helm-XXXXXX")"
  log "downloading helm ${HELM_VERSION}"
  curl -fsSL --retry 3 -o "${tmp}/helm.tar.gz" "https://get.helm.sh/helm-${HELM_VERSION}-${p}.tar.gz"
  got="$(sha256_of "${tmp}/helm.tar.gz")"
  if [[ "${got}" != "${want}" ]]; then
    rm -rf "${tmp}"
    die "checksum mismatch for helm ${HELM_VERSION} (${p}): got ${got}, want ${want}"
  fi
  tar -xzf "${tmp}/helm.tar.gz" -C "${tmp}" "${p}/helm"
  chmod +x "${tmp}/${p}/helm"
  mv "${tmp}/${p}/helm" "${BIN}/helm"
  printf '%s\n' "${stamp}" >"${BIN}/helm.stamp"
  rm -rf "${tmp}"
}

cmd_helm() {
  refuse_tmpfs
  fetch_helm
  printf '%s\n' "${BIN}/helm"
}

ensure_tools() {
  for tool in docker go git curl; do
    command -v "${tool}" >/dev/null 2>&1 || die "${tool} is required and not on PATH"
  done
  mkdir -p "${BIN}"
  local p
  p="$(platform)"
  fetch_pinned "${BIN}/kind" \
    "https://github.com/kubernetes-sigs/kind/releases/download/${KIND_VERSION}/kind-${p}" \
    "$(kind_sha256 "${p}")"
  fetch_pinned "${BIN}/kubectl" \
    "https://dl.k8s.io/release/${KUBECTL_VERSION}/bin/${p/-//}/kubectl" \
    "$(kubectl_sha256 "${p}")"
  fetch_helm
  export PATH="${BIN}:${PATH}"
}

ensure_source() {
  if [[ ! -d "${SRC}/.git" ]]; then
    log "cloning Substrate ${SUBSTRATE_VERSION} into ${SRC}"
    git clone --quiet "${SUBSTRATE_REPO}" "${SRC}"
  fi
  if [[ "$(git -C "${SRC}" rev-parse HEAD)" != "${SUBSTRATE_COMMIT}" ]]; then
    git -C "${SRC}" fetch --quiet --tags origin
    git -C "${SRC}" checkout --quiet --detach "${SUBSTRATE_COMMIT}"
  fi
  local tagged
  tagged="$(git -C "${SRC}" rev-parse "${SUBSTRATE_VERSION}^{commit}")"
  [[ "${tagged}" == "${SUBSTRATE_COMMIT}" ]] ||
    die "tag ${SUBSTRATE_VERSION} is ${tagged} upstream, not the pinned ${SUBSTRATE_COMMIT}"
}

cluster_exists() {
  kind get clusters 2>/dev/null | grep -qx "${CLUSTER}"
}

# The id of the cluster's node container, or nothing.
node_id() {
  docker inspect -f '{{.Id}}' "${CLUSTER}-control-plane" 2>/dev/null || true
}

# Whether this script created the cluster that is running under the name:
# the record exists and names the node container that is there now.
owned() {
  local recorded current
  [[ -f "${OWNER_FILE}" ]] || return 1
  recorded="$(sed -n 's/^node=//p' "${OWNER_FILE}")"
  current="$(node_id)"
  [[ -n "${recorded}" && "${recorded}" == "${current}" ]]
}

record_owner() {
  local id
  id="$(node_id)"
  [[ -n "${id}" ]] || die "could not read ${CLUSTER}-control-plane's container id to record that this script created it"
  printf 'cluster=%s
node=%s
' "${CLUSTER}" "${id}" >"${OWNER_FILE}"
  log "recorded ${CLUSTER} as created by this script in ${OWNER_FILE}"
}

not_owned_message() {
  printf '%s' "cluster ${CLUSTER} exists, and this script has no record of creating it (${OWNER_FILE} is missing or names another node container), so it will not $1 it. Choose another name with DAD_SUBSTRATE_KIND_CLUSTER; otherwise remove it yourself."
}

registry_id() {
  docker inspect -f '{{.Id}}' "${REGISTRY}" 2>/dev/null || true
}

# Substrate's create-kind-cluster.sh deletes a running kind-registry that is
# not mapped to its port, without asking whose it is. Refuse before it runs
# when the registry there is not Substrate's own, or serves another port.
guard_registry() {
  local label running
  [[ -n "$(registry_id)" ]] || return 0
  label="$(docker inspect -f '{{index .Config.Labels "created-by"}}' "${REGISTRY}" 2>/dev/null || true)"
  [[ "${label}" == "agent-substrate" ]] ||
    die "a container named ${REGISTRY} exists that Substrate's script did not create (created-by=${label:-none}); Substrate's script would replace it. Remove or rename it yourself, then run up again."
  running="$(docker inspect -f '{{.State.Running}}' "${REGISTRY}" 2>/dev/null || true)"
  if [[ "${running}" == "true" ]] && ! docker port "${REGISTRY}" 2>/dev/null | grep -q ":${REGISTRY_PORT}\$"; then
    die "${REGISTRY} runs on another port than ${REGISTRY_PORT}, and Substrate's script would delete and recreate it, cutting off the clusters that use it. Set KIND_REGISTRY_PORT to the port it serves, or remove it yourself."
  fi
}

# The registry port the cluster was created with, as Substrate's
# create-kind-cluster.sh documents it in kube-public/local-registry-hosting
# (host: "localhost:<port>"), or nothing when it cannot be read.
cluster_registry_port() {
  kubectl --context "${CONTEXT}" -n kube-public get configmap local-registry-hosting \
    -o jsonpath='{.data.localRegistryHosting\.v1}' 2>/dev/null |
    sed -n 's/^host: *"\{0,1\}localhost:\([0-9][0-9]*\)"\{0,1\} *$/\1/p' | head -n 1
}

# A reused cluster keeps the registry port it was created with: the env file
# names that port, and an explicit KIND_REGISTRY_PORT naming another is
# refused before anything in the cluster changes.
adopt_registry_port() {
  local configured
  configured="$(cluster_registry_port || true)"
  [[ -n "${configured}" ]] ||
    die "could not read the registry port ${CLUSTER} was created with (kube-public/local-registry-hosting); nothing was changed. Recreate it with '$0 down' and '$0 up'."
  if [[ -n "${KIND_REGISTRY_PORT:-}" && "${KIND_REGISTRY_PORT}" != "${configured}" ]]; then
    die "${CLUSTER} was created with its registry on port ${configured}, and KIND_REGISTRY_PORT is ${KIND_REGISTRY_PORT}; nothing was changed. Unset KIND_REGISTRY_PORT, or set it to ${configured}, to reuse this cluster; or recreate it on the new port with '$0 down' and '$0 up'."
  fi
  REGISTRY_PORT="${configured}"
  export KIND_REGISTRY_PORT="${configured}"
}

node_ip() {
  docker inspect -f '{{with index .NetworkSettings.Networks "kind"}}{{.IPAddress}}{{end}}' \
    "${CLUSTER}-control-plane"
}

# Substrate's installer, with the three things M1 hit worked around:
# - it targets the cluster named `kind` unless told otherwise (KIND_CLUSTER_NAME
#   is the environment form of --kind-cluster-name, read by both
#   create-kind-cluster.sh and ate-setup);
# - a docker-container buildx builder breaks its pushes to the local registry
#   (BUILDX_BUILDER=default);
# - the gVisor worker image is built only when a demo is deployed, so the
#   counter demo is deployed and deleted again, which leaves the image in the
#   local registry for the deck's own WorkerPool.
# ANTHROPIC_API_KEY is unset so no demo is handed a real key.
ate_setup() {
  (
    cd "${SRC}"
    env -u ANTHROPIC_API_KEY \
      KIND_CLUSTER_NAME="${CLUSTER}" ATE_INSTALL_KIND=true BUILDX_BUILDER=default \
      go run ./cmd/ate-setup "$@"
  )
}

kubectl_ate() {
  (cd "${SRC}" && go run ./cmd/kubectl-ate --context "${CONTEXT}" "$@")
}

expose_endpoints() {
  log "exposing the control API (:${API_NODE_PORT}) and the router (:${ROUTER_NODE_PORT}) on the node"
  kubectl --context "${CONTEXT}" apply -f - <<EOF
apiVersion: v1
kind: Service
metadata:
  name: dad-api-nodeport
  namespace: ate-system
  labels: {created-by: dot-agent-deck-substrate-kind}
spec:
  type: NodePort
  selector: {app: ate-api-server}
  ports:
  - {name: grpc, port: 443, targetPort: 443, nodePort: ${API_NODE_PORT}}
---
apiVersion: v1
kind: Service
metadata:
  name: dad-router-nodeport
  namespace: ate-system
  labels: {created-by: dot-agent-deck-substrate-kind}
spec:
  type: NodePort
  selector: {app: atenet-router}
  ports:
  - {name: connect-tls, port: 8444, targetPort: connect-tls, nodePort: ${ROUTER_NODE_PORT}}
---
# Substrate admits the control API only from namespaces labelled
# ate.dev/api-access=true; a daemon on this machine comes through the NodePort
# instead. Development cluster only: the API still requires TLS and a token.
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: dad-host-api-access
  namespace: ate-system
  labels: {created-by: dot-agent-deck-substrate-kind}
spec:
  podSelector:
    matchLabels: {app: ate-api-server}
  policyTypes: [Ingress]
  ingress:
  - from:
    - ipBlock: {cidr: 0.0.0.0/0}
    ports:
    - {protocol: TCP, port: 443}
EOF
}

write_env_file() {
  local ip value
  ip="$(node_ip)"
  [[ -n "${ip}" ]] || die "could not read ${CLUSTER}-control-plane's address on the kind network"
  local port
  for port in "${API_NODE_PORT}" "${ROUTER_NODE_PORT}"; do
    reachable "${ip}" "${port}" ||
      die "${ip}:${port}, the node's address on the kind network, is not reachable from this machine, so the deck could not reach Substrate there; this script needs Docker Engine on Linux, where that network is routed to the host (Docker Desktop keeps it inside its VM). No env file was written."
  done
  # One NAME=value per line, read as data (docs/develop/substrate-kind.md):
  # a value holding a line break would end its line early.
  for value in "${CLUSTER}" "${KUBECONFIG}" "${CONTEXT}" "${ATESPACE}" "${REGISTRY_PORT}"; do
    [[ "${value}" != *$'\n'* ]] || die "a setting holds a line break, which the env file cannot carry: ${value}"
  done
  cat >"${ENV_FILE}" <<EOF
# Written by scripts/substrate-kind.sh up. No secret is in this file: the
# kubeconfig it names holds the cluster's admin credentials and stays beside it.
DAD_SUBSTRATE_KIND_CLUSTER=${CLUSTER}
DAD_SUBSTRATE_KIND_KUBECONFIG=${KUBECONFIG}
DAD_SUBSTRATE_KIND_CONTEXT=${CONTEXT}
DAD_SUBSTRATE_KIND_CONTROL_API=${ip}:${API_NODE_PORT}
DAD_SUBSTRATE_KIND_ROUTER=${ip}:${ROUTER_NODE_PORT}
DAD_SUBSTRATE_KIND_ATESPACE=${ATESPACE}
EOF
  chmod 600 "${ENV_FILE}" "${KUBECONFIG}"
  log "wrote ${ENV_FILE}"
}

ensure_atespace() {
  local name="$1"
  if kubectl_ate get atespace "${name}" >/dev/null 2>&1; then
    log "atespace ${name} exists"
  else
    log "creating atespace ${name}"
    kubectl_ate create atespace "${name}"
  fi
}

cmd_up() {
  refuse_non_linux
  refuse_unsupported_docker
  refuse_tmpfs
  ensure_tools
  ensure_source
  if cluster_exists; then
    owned || die "$(not_owned_message "install into")"
    log "cluster ${CLUSTER} exists and this script created it; refreshing its kubeconfig"
    kind export kubeconfig --name "${CLUSTER}" >/dev/null
    adopt_registry_port
    log "reusing ${CLUSTER} with its registry on port ${REGISTRY_PORT}"
  else
    guard_registry
    local registry_before
    registry_before="$(registry_id)"
    log "creating cluster ${CLUSTER} with Substrate's hack/create-kind-cluster.sh"
    (cd "${SRC}" && KIND_CLUSTER_NAME="${CLUSTER}" hack/create-kind-cluster.sh)
    record_owner
    if [[ -z "${registry_before}" && -n "$(registry_id)" ]]; then
      registry_id >"${REGISTRY_OWNER_FILE}"
      log "recorded ${REGISTRY} as created by this script in ${REGISTRY_OWNER_FILE}"
    fi
  fi
  log "installing Substrate ${SUBSTRATE_VERSION} (builds its images from source; a few minutes)"
  ate_setup deploy ate-system \
    --sandbox-classes=gvisor \
    --credential-provider='{"name":"k8s.io"}' \
    --ingress-allowed-spiffe-ids="${INGRESS_SPIFFE_ID}"
  log "building the gVisor worker image by deploying, then deleting, the counter demo"
  ate_setup deploy demo counter
  ate_setup delete demo counter || log "warning: deleting the counter demo failed; delete it with ate-setup delete demo counter"
  expose_endpoints
  ensure_atespace "${ATESPACE}"
  write_env_file
  cmd_image
  cmd_workerpool
  cmd_status
}

cmd_down() {
  local purge=false arg
  for arg in "$@"; do
    case "${arg}" in
      --purge) purge=true ;;
      *) die "down takes only --purge, not ${arg}" ;;
    esac
  done
  export PATH="${BIN}:${PATH}"
  if command -v kind >/dev/null 2>&1 && cluster_exists; then
    owned || die "$(not_owned_message "delete")"
    log "deleting cluster ${CLUSTER}"
    kind delete cluster --name "${CLUSTER}"
  else
    log "no cluster named ${CLUSTER}"
  fi
  rm -f "${KUBECONFIG}" "${ENV_FILE}" "${OWNER_FILE}" "${IMAGES_VALUES}"
  # The local registry is shared by every Substrate KinD cluster on this
  # machine (its name is fixed by Substrate's script), so it goes only with
  # the last one, and only when this script's up created it.
  local recorded
  recorded="$(cat "${REGISTRY_OWNER_FILE}" 2>/dev/null || true)"
  if command -v kind >/dev/null 2>&1 && [[ -z "$(kind get clusters 2>/dev/null)" ]] &&
    [[ -n "${recorded}" && "${recorded}" == "$(registry_id)" ]]; then
    log "no KinD cluster is left; deleting the ${REGISTRY} container this script created"
    docker rm -f "${REGISTRY}" >/dev/null
    rm -f "${REGISTRY_OWNER_FILE}"
  fi
  if [[ "${purge}" == true ]]; then
    log "removing ${BIN} and ${SRC}"
    rm -rf "${BIN}" "${SRC}"
  fi
}

cmd_status() {
  export PATH="${BIN}:${PATH}"
  if command -v kind >/dev/null 2>&1 && cluster_exists; then
    if owned; then
      echo "cluster ${CLUSTER}: running, created by this script"
    else
      echo "cluster ${CLUSTER}: running, NOT created by this script (no matching ${OWNER_FILE}); up and down will refuse it"
    fi
    kubectl --context "${CONTEXT}" -n ate-system get deploy,ds 2>/dev/null || true
  else
    echo "cluster ${CLUSTER}: not found"
  fi
  if [[ -f "${ENV_FILE}" ]]; then
    echo "env file: ${ENV_FILE}"
    grep -v '^#' "${ENV_FILE}"
  fi
}

# --- the deck's own pieces (PRD #2662 M2) ---------------------------------
AGENT_IMAGE="dot-agent-deck-agent"
DECK_IMAGE="dot-agent-deck-deck"
DECK_E2E_IMAGE="dot-agent-deck-deck-e2e"
AGENT_E2E_IMAGE="dot-agent-deck-agent-e2e"
IMAGES_VALUES="${DIR}/images-${CLUSTER}.yaml"
WORKER_NAMESPACE="dad-workers"
WORKER_POOL="dot-agent-deck"
WORKER_REPLICAS="${DAD_SUBSTRATE_KIND_WORKERS:-2}"
SECRET_NAMESPACE="dad-secrets"
SECRET_NAME="anthropic"
SECRET_KEY="api-key"
# `secret --dummy`: fixed values that are not credentials, one key per
# credential the deck injects (src/substrate/credentials.rs).
DUMMY_SECRET_NAME="dad-dummy"
DUMMY_VALUES=(
  "anthropic=DUMMY-ANTHROPIC-INJECTED"
  "openai=DUMMY-OPENAI-INJECTED"
  "basic=RFVNTVktR0lULUlOSkVDVEVE"
  "token=DUMMY-GH-INJECTED"
  "claude-token=DUMMY-CLAUDE-TOKEN-INJECTED"
  "gemini=DUMMY-GEMINI-INJECTED"
)
DUMMY=0
STUB_NAMESPACE="dad-stub"
# A Service for each host a test's agent asks for: those the credentials are
# for, and docs.example.com, a site a test allows.
STUB_HOSTS=(api-anthropic-com api-openai-com github-com api-github-com gitlab-example-com models-example-com docs-example-com generativelanguage-googleapis-com)
POLICY_CONFIGMAP="k8s-credential-provider-namespace-policy"

# Set NAME=VALUE in the env file, replacing an earlier line of that name.
set_env_line() {
  local name="$1" value="$2" tmp
  [[ -f "${ENV_FILE}" ]] || die "no env file at ${ENV_FILE}; run up first"
  [[ "${value}" != *$'\n'* ]] || die "${name} holds a line break, which the env file cannot carry"
  tmp="${ENV_FILE}.new"
  grep -v "^${name}=" "${ENV_FILE}" >"${tmp}" || true
  printf '%s=%s\n' "${name}" "${value}" >>"${tmp}"
  chmod 600 "${tmp}"
  mv "${tmp}" "${ENV_FILE}"
}

unset_env_line() {
  local name="$1" tmp
  [[ -f "${ENV_FILE}" ]] || return 0
  tmp="${ENV_FILE}.new"
  grep -v "^${name}=" "${ENV_FILE}" >"${tmp}" || true
  chmod 600 "${tmp}"
  mv "${tmp}" "${ENV_FILE}"
}

require_owned_cluster() {
  refuse_non_linux
  refuse_unsupported_docker
  export PATH="${BIN}:${PATH}"
  command -v kind >/dev/null 2>&1 && cluster_exists || die "no cluster named ${CLUSTER}; run up first"
  owned || die "$(not_owned_message "$1")"
}

# The digest a tag in the local registry names, from the registry's own
# answer (the image index for a multi-platform image).
registry_digest() {
  local repo="$1" tag="$2"
  curl -fsSI \
    -H 'Accept: application/vnd.oci.image.index.v1+json' \
    -H 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' \
    -H 'Accept: application/vnd.oci.image.manifest.v1+json' \
    -H 'Accept: application/vnd.docker.distribution.manifest.v2+json' \
    "http://localhost:${REGISTRY_PORT}/v2/${repo}/manifests/${tag}" |
    tr -d '\r' | sed -n 's/^[Dd]ocker-[Cc]ontent-[Dd]igest: //p'
}

# Push the image $1 of the local registry's repository $2 and print its
# reference by digest.
push_image() {
  local tag="$1" repo="$2" ref
  docker push --quiet "${tag}" >/dev/null || die "could not push ${tag}"
  ref="$(docker inspect -f '{{range .RepoDigests}}{{println .}}{{end}}' "${tag}" |
    grep "^localhost:${REGISTRY_PORT}/${repo}@sha256:" | head -n1)"
  [[ -n "${ref}" ]] || die "pushed ${tag}, but could not read its digest"
  printf '%s\n' "${ref}"
}

# Build target $1 of images/Dockerfile as repository $2 in the local registry,
# push it, and print the reference by digest. Both targets share the stage
# that compiles the deck, so the second build reuses the first one's.
build_image() {
  local target="$1" repo="$2" version="$3" features="${4:-}" tag
  tag="localhost:${REGISTRY_PORT}/${repo}:dev"
  log "building ${tag} from images/Dockerfile (target ${target}), version ${version:-unknown}${features:+, features ${features}}"
  DOCKER_BUILDKIT=1 BUILDX_BUILDER=default docker build \
    --build-arg "DAD_VERSION=${version}" --build-arg "DAD_FEATURES=${features}" --target "${target}" \
    -f "${CHECKOUT}/images/Dockerfile" -t "${tag}" "${CHECKOUT}" >&2 ||
    die "could not build ${tag}"
  push_image "${tag}" "${repo}"
}

# The agent image $1 with Antigravity added (images/Dockerfile.antigravity), as
# repository $2 in the local registry; prints the reference by digest.
build_antigravity_image() {
  local base="$1" repo="$2" tag
  tag="localhost:${REGISTRY_PORT}/${repo}:antigravity"
  log "building ${tag}: ${base} with Antigravity"
  DOCKER_BUILDKIT=1 BUILDX_BUILDER=default docker build --build-arg "BASE=${base}" \
    -f "${CHECKOUT}/images/Dockerfile.antigravity" -t "${tag}" "${CHECKOUT}/images" >&2 ||
    die "could not build ${tag}"
  push_image "${tag}" "${repo}"
}

cmd_image() {
  local e2e=false arg
  for arg in "$@"; do
    case "${arg}" in
      --e2e) e2e=true ;;
      *) die "image takes only --e2e, not ${arg}" ;;
    esac
  done
  require_owned_cluster "build an image for"
  local version agent deck deck_e2e agent_e2e
  # The build context carries no .git, so the image's binary learns its
  # version from the checkout's tag, as a local build does; without it the
  # binary reports the 0.1.0 placeholder and the deck warns that its hooks
  # run another version.
  version="$(git -C "${CHECKOUT}" describe --tags --abbrev=0 2>/dev/null || true)"
  log "the first build compiles the deck: several minutes"
  agent="$(build_image agent "${AGENT_IMAGE}" "${version}")"
  deck="$(build_image deck "${DECK_IMAGE}" "${version}")"
  set_env_line DAD_SUBSTRATE_KIND_IMAGE "${agent}"
  set_env_line DAD_SUBSTRATE_KIND_DECK_IMAGE "${deck}"
  # The cluster's nodes pull localhost:<port> from the local registry.
  printf '# Written by scripts/substrate-kind.sh image: the chart'"'"'s images, as\n# this checkout built them. Pass it to helm with -f.\nimages:\n  deck: %s\n  agent: %s\n' \
    "${deck}" "${agent}" >"${IMAGES_VALUES}"
  log "the agent image is ${agent}"
  log "the deck image is ${deck}"
  log "wrote the chart's images values to ${IMAGES_VALUES}"
  if [[ "${e2e}" == true ]]; then
    deck_e2e="$(build_image deck "${DECK_E2E_IMAGE}" "${version}" e2e)"
    set_env_line DAD_SUBSTRATE_KIND_DECK_E2E_IMAGE "${deck_e2e}"
    log "the e2e deck image is ${deck_e2e}"
    agent_e2e="$(build_image agent "${AGENT_E2E_IMAGE}" "${version}" e2e)"
    set_env_line DAD_SUBSTRATE_KIND_AGENT_E2E_PLAIN_IMAGE "${agent_e2e}"
    log "the e2e agent image without Antigravity is ${agent_e2e}"
    agent_e2e="$(build_antigravity_image "${agent_e2e}" "${AGENT_E2E_IMAGE}")"
    set_env_line DAD_SUBSTRATE_KIND_AGENT_E2E_IMAGE "${agent_e2e}"
    log "the e2e agent image is ${agent_e2e}"
  fi
}

cmd_workerpool() {
  require_owned_cluster "create a WorkerPool in"
  local digest
  digest="$(registry_digest ateworker-gvisor latest)"
  [[ "${digest}" == sha256:* ]] ||
    die "the gVisor worker image is not in the local registry (localhost:${REGISTRY_PORT}/ateworker-gvisor:latest); run up, which builds it"
  log "creating WorkerPool ${WORKER_NAMESPACE}/${WORKER_POOL} (${WORKER_REPLICAS} workers)"
  kubectl --context "${CONTEXT}" apply -f - <<EOF
apiVersion: v1
kind: Namespace
metadata:
  name: ${WORKER_NAMESPACE}
  labels: {created-by: dot-agent-deck-substrate-kind}
---
apiVersion: ate.dev/v1
kind: WorkerPool
metadata:
  name: ${WORKER_POOL}
  namespace: ${WORKER_NAMESPACE}
  labels: {workload: dot-agent-deck, created-by: dot-agent-deck-substrate-kind}
spec:
  replicas: ${WORKER_REPLICAS}
  workerImage: localhost:${REGISTRY_PORT}/ateworker-gvisor@${digest}
  sandboxClasses:
  - name: gvisor
  template:
    # A worker's limits are the ceiling of one actor on it, so they are
    # larger than the agent's size the tests set (1 CPU, 2Gi).
    resources:
      limits:
        cpu: "2"
        memory: 3Gi
      requests:
        cpu: 250m
        memory: 3Gi
EOF
  kubectl --context "${CONTEXT}" -n "${WORKER_NAMESPACE}" wait \
    --for=jsonpath='{.status.readyReplicas}'="${WORKER_REPLICAS}" \
    "workerpool/${WORKER_POOL}" --timeout=10m
}

# The label this script puts on what it creates, and reads back before it
# changes or deletes anything: a namespace or a Secret without it is someone
# else's, and is never overwritten or deleted.
OWNER_LABEL="created-by"
OWNER_VALUE="dot-agent-deck-substrate-kind"

kc() { kubectl --context "${CONTEXT}" "$@"; }

# Whether $1 (kind/name; in namespace $2, or cluster-wide when $2 is empty)
# is absent, ours (labelled by this script) or foreign. Fails when the
# cluster cannot be read, rather than guessing.
ownership() {
  local found
  if [[ -n "$2" ]]; then
    found="$(kc -n "$2" get "$1" --ignore-not-found -o "jsonpath={.metadata.name}|{.metadata.labels.${OWNER_LABEL}}")" || return 1
  else
    found="$(kc get "$1" --ignore-not-found -o "jsonpath={.metadata.name}|{.metadata.labels.${OWNER_LABEL}}")" || return 1
  fi
  case "${found}" in
    "") echo absent ;;
    *"|${OWNER_VALUE}") echo ours ;;
    *) echo foreign ;;
  esac
}

# The credential provider's namespace policy, as this script writes it.
secret_policy() {
  printf 'policies:
- atespace: %s
  allowedNamespaces:
  - %s' "${ATESPACE}" "${SECRET_NAMESPACE}"
}

read_policy() {
  kc -n ate-system get configmap "${POLICY_CONFIGMAP}" -o 'jsonpath={.data.namespace-policy\.yaml}'
}

# The annotation that records, on the policy's ConfigMap, that the grant in it
# is this script's: the text alone does not say so, since someone may have
# written the same grant by hand.
GRANT_ANNOTATION="granted-by"

# The policy with who granted it, read at once: "<annotation>|<policy>".
read_policy_owner() {
  kc -n ate-system get configmap "${POLICY_CONFIGMAP}" \
    -o "jsonpath={.metadata.annotations.${GRANT_ANNOTATION}}|{.data.namespace-policy\.yaml}"
}

# Write policy $1, without the annotation: kubectl apply takes off one this
# script put there.
write_policy() {
  kc -n ate-system create configmap "${POLICY_CONFIGMAP}" \
    --from-literal=namespace-policy.yaml="$1" --dry-run=client -o yaml |
    kc apply -f - >/dev/null
}

# Write this script's grant, and that it is this script's, in one change.
install_grant() {
  kc -n ate-system create configmap "${POLICY_CONFIGMAP}" \
    --from-literal=namespace-policy.yaml="$(secret_policy)" --dry-run=client -o yaml |
    kc annotate --local -f - "${GRANT_ANNOTATION}=${OWNER_VALUE}" -o yaml |
    kc apply -f - >/dev/null
}

# What namespace $1 holds besides what Kubernetes puts in every namespace;
# empty when nothing else is there. Called after this script's own objects
# are deleted, so one still under its name (one someone put in its place)
# keeps the namespace like anything else would. Events, which the cluster
# writes about pods that ran there, are not counted. The kinds come
# from the cluster's discovery, not a list written here, so a NetworkPolicy
# or a custom resource counts too; a discovery or listing that fails answers
# "unknown", so the namespace is kept.
namespace_others() {
  local kinds listed
  kinds="$(kc api-resources --verbs=list --namespaced -o name)" ||
    { echo "unknown (the cluster's resource kinds could not be discovered)"; return 0; }
  [[ -n "${kinds}" ]] || { echo "unknown (discovery returned no resource kinds)"; return 0; }
  # Its stderr (deprecation warnings for some kinds) is shown only when the
  # listing fails.
  local err="${DIR}/namespace-list-$$.err"
  if ! listed="$(kc -n "$1" get "$(paste -sd, - <<<"${kinds}")" -o name 2>"${err}")"; then
    cat "${err}" >&2
    rm -f "${err}"
    echo "unknown (the namespace could not be listed)"
    return 0
  fi
  rm -f "${err}"
  grep -v -x -e '' -e 'configmap/kube-root-ca.crt' -e 'serviceaccount/default' \
    -e 'event/.*' -e 'event\.events\.k8s\.io/.*' <<<"${listed}" || true
}

# Delete $2/$3 (kind/name) in namespace $1 when this script labelled it,
# through its API path $4. The delete is pinned to the UID read before the
# label, so an object someone put in its place meanwhile is not deleted.
delete_owned() {
  local uid state body
  uid="$(kc -n "$1" get "$2/$3" --ignore-not-found -o 'jsonpath={.metadata.uid}')" &&
    state="$(ownership "$2/$3" "$1")" || die "cannot read $2/$3 in namespace $1"
  case "${state}" in
    absent) return 0 ;;
    foreign)
      log "left $2/$3 in namespace $1 alone: this script did not create it"
      return 0
      ;;
  esac
  [[ -n "${uid}" ]] || return 0
  body="${DIR}/delete-$2-$3-$$.json"
  printf '{"kind":"DeleteOptions","apiVersion":"v1","propagationPolicy":"Foreground","preconditions":{"uid":"%s"}}' "${uid}" >"${body}"
  kc delete --raw "$4" -f "${body}" >/dev/null || { rm -f "${body}"; die "could not delete $2/$3 in namespace $1"; }
  rm -f "${body}"
}

# Delete this script's Secret, pinned to the UID read with its label, so a
# Secret someone put in its place meanwhile is not deleted.
delete_owned_secret() {
  local uid body
  [[ "$(ownership "secret/${SECRET_NAME}" "${SECRET_NAMESPACE}")" == ours ]] || return 0
  uid="$(kc -n "${SECRET_NAMESPACE}" get secret "${SECRET_NAME}" -o 'jsonpath={.metadata.uid}')"
  [[ -n "${uid}" ]] || return 0
  body="${DIR}/secret-delete-$$.json"
  printf '{"kind":"DeleteOptions","apiVersion":"v1","preconditions":{"uid":"%s"}}' "${uid}" >"${body}"
  kc delete --raw "/api/v1/namespaces/${SECRET_NAMESPACE}/secrets/${SECRET_NAME}" -f "${body}" >/dev/null
  rm -f "${body}"
}

# Let the ate-client service account read the one ConfigMap a cluster deck's
# readiness check reads, as the deck's chart lets the deck's own account.
grant_policy_read() {
  kc apply -f - >/dev/null <<EOF_RBAC
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: dad-deck-policy-read
  namespace: ate-system
  labels: {${OWNER_LABEL}: ${OWNER_VALUE}}
rules:
- apiGroups: [""]
  resources: [configmaps]
  resourceNames: [${POLICY_CONFIGMAP}]
  verbs: [get]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: dad-deck-policy-read
  namespace: ate-system
  labels: {${OWNER_LABEL}: ${OWNER_VALUE}}
roleRef: {apiGroup: rbac.authorization.k8s.io, kind: Role, name: dad-deck-policy-read}
subjects:
- {kind: ServiceAccount, name: ate-client, namespace: ate-system}
EOF_RBAC
}

new_uuid() { cat /proc/sys/kernel/random/uuid; }

# A router certificate from Substrate's podidentity signer for the
# atenet-client service account, written to $1 as a podCertificate volume
# writes one: the private key, then the chain. The request names a pod that
# does not exist, which the development cluster's admin may ask for; a deck's
# pod gets its own certificate from the kubelet and asks for nothing.
write_router_identity() {
  local out="$1" name="dad-cluster-dir-$$-${RANDOM}" csr chain="" condition try
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "${out}" 2>/dev/null
  csr="$(openssl req -new -key "${out}" -subj / -outform DER | base64 | tr -d '\n')"
  kc create -f - >/dev/null <<EOF_PCR
apiVersion: certificates.k8s.io/v1
kind: PodCertificateRequest
metadata:
  name: ${name}
  namespace: ate-system
  labels: {${OWNER_LABEL}: ${OWNER_VALUE}}
spec:
  signerName: podidentity.podcert.ate.dev/identity
  podName: ${name}
  podUID: $(new_uuid)
  serviceAccountName: atenet-client
  serviceAccountUID: $(new_uuid)
  nodeName: ${name}
  nodeUID: $(new_uuid)
  maxExpirationSeconds: 86400
  stubPKCS10Request: ${csr}
EOF_PCR
  for try in $(seq 1 60); do
    chain="$(kc -n ate-system get podcertificaterequest "${name}" -o 'jsonpath={.status.certificateChain}')" || chain=""
    [[ -n "${chain}" ]] && break
    sleep 0.5
  done
  condition="$(kc -n ate-system get podcertificaterequest "${name}" -o 'jsonpath={.status.conditions[*].type}' 2>/dev/null || true)"
  kc -n ate-system delete podcertificaterequest "${name}" --wait=false >/dev/null || true
  [[ -n "${chain}" ]] || die "Substrate's signer issued no router certificate within 30s (conditions: ${condition:-none})"
  printf '%s\n' "${chain}" >>"${out}"
}

cmd_cluster_dir() {
  local out="$1" server tmp agent_image
  require_owned_cluster "read credentials from"
  command -v openssl >/dev/null 2>&1 || die "openssl is required and not on PATH"
  [[ -f "${ENV_FILE}" ]] || die "no env file at ${ENV_FILE}; run up first"
  mkdir -p "${out}"
  chmod 700 "${out}"
  tmp="$(mktemp -d "${out}/.new-XXXXXX")"
  umask 077
  grant_policy_read
  server="$(kc config view --minify -o 'jsonpath={.clusters[0].cluster.server}')"
  agent_image="$(sed -n 's/^DAD_SUBSTRATE_KIND_IMAGE=//p' "${ENV_FILE}")"
  [[ -n "${agent_image}" ]] || die "no agent image in ${ENV_FILE}; run image first"
  # The agent image and the first default size, as the chart writes them; the
  # size fits this cluster's workers (see workerpool).
  cat >"${tmp}/install.toml" <<EOF_INSTALL
control_api = "$(sed -n 's/^DAD_SUBSTRATE_KIND_CONTROL_API=//p' "${ENV_FILE}")"
router = "$(sed -n 's/^DAD_SUBSTRATE_KIND_ROUTER=//p' "${ENV_FILE}")"
atespace = "$(sed -n 's/^DAD_SUBSTRATE_KIND_ATESPACE=//p' "${ENV_FILE}")"
kubernetes_api = "${server}"
agent_image = "${agent_image}"
default_size = { cpu = "1", memory = "2Gi" }
EOF_INSTALL
  kc get clustertrustbundles -l podcert.ate.dev/canarying=live \
    -o 'jsonpath={range .items[?(@.spec.signerName=="servicedns.podcert.ate.dev/identity")]}{.spec.trustBundle}{"\n"}{end}' \
    >"${tmp}/substrate-ca.crt"
  [[ -s "${tmp}/substrate-ca.crt" ]] || die "the cluster publishes no CA for Substrate's serving certificates"
  kc -n ate-system create token ate-client --audience=api.ate-system.svc --duration=2h >"${tmp}/control-api-token"
  kc -n ate-system create token ate-client --duration=2h >"${tmp}/kubernetes-token"
  kc config view --minify --raw -o 'jsonpath={.clusters[0].cluster.certificate-authority-data}' |
    base64 -d >"${tmp}/kubernetes-ca.crt"
  write_router_identity "${tmp}/router-identity.pem"
  mv -f "${tmp}"/* "${out}/"
  rmdir "${tmp}"
  log "wrote a cluster deck's files to ${out}"
}

# Delete namespace $1 when this script created it and nothing else is in it;
# otherwise say what keeps it.
delete_owned_namespace() {
  local others
  [[ "$(ownership "namespace/$1" "")" == ours ]] || return 0
  others="$(namespace_others "$1")"
  if [[ -n "${others}" ]]; then
    log "kept namespace $1: it holds, or may hold, what this script did not put there ($(tr '\n' ' ' <<<"${others}"))"
    return 0
  fi
  kc delete namespace "$1" --ignore-not-found --wait=true >/dev/null
}

# What `secret` changed so far, undone when it fails part way (its EXIT trap).
SECRET_DONE=0
SECRET_MADE_NS=0
SECRET_MADE_SECRET=0
SECRET_OLD_POLICY=""
SECRET_CHANGED_POLICY=0
secret_undo() {
  [[ "${SECRET_DONE}" == 1 ]] && return 0
  [[ "${SECRET_MADE_NS}${SECRET_MADE_SECRET}${SECRET_CHANGED_POLICY}" == 000 ]] && return 0
  set +o errexit
  log "setting up the Secret failed; undoing what this run changed"
  if [[ "${SECRET_CHANGED_POLICY}" == 1 && "$(read_policy_owner)" == "${OWNER_VALUE}|$(secret_policy)" ]]; then
    write_policy "${SECRET_OLD_POLICY}"
    kc -n ate-system rollout restart deployment/k8s-credential-provider >/dev/null
  fi
  [[ "${SECRET_MADE_SECRET}" == 1 ]] && delete_owned_secret
  [[ "${SECRET_MADE_NS}" == 1 ]] && delete_owned_namespace "${SECRET_NAMESPACE}"
  set -o errexit
}

cmd_secret() {
  require_owned_cluster "put a Secret in"
  [[ "${DUMMY}" == 1 || -n "${ANTHROPIC_API_KEY:-}" ]] || die "ANTHROPIC_API_KEY is not set in this shell; nothing was created"
  local current wanted ns_state secret_state=absent
  current="$(read_policy)"
  wanted="$(secret_policy)"
  if [[ "${current}" != "${wanted}" ]] && ! grep -qx 'policies: \[\]' <<<"${current}"; then
    die "the credential provider's namespace policy (ate-system/${POLICY_CONFIGMAP}) already grants something this script did not write; add atespace ${ATESPACE} -> ${SECRET_NAMESPACE} to it yourself"
  fi
  ns_state="$(ownership "namespace/${SECRET_NAMESPACE}" "")" || die "cannot read namespace ${SECRET_NAMESPACE}; nothing was created"
  [[ "${ns_state}" != foreign ]] ||
    die "namespace ${SECRET_NAMESPACE} exists and this script did not create it (no ${OWNER_LABEL}=${OWNER_VALUE} label); nothing was created"
  if [[ "${ns_state}" == ours ]]; then
    secret_state="$(ownership "secret/${SECRET_NAME}" "${SECRET_NAMESPACE}")" || die "cannot read Secret ${SECRET_NAMESPACE}/${SECRET_NAME}; nothing was created"
    [[ "${secret_state}" != foreign ]] ||
      die "Secret ${SECRET_NAMESPACE}/${SECRET_NAME} exists and this script did not create it; nothing was changed"
  fi
  # From here on, a failure undoes what this run changed.
  trap secret_undo EXIT
  if [[ "${ns_state}" == absent ]]; then
    SECRET_MADE_NS=1
    kc create namespace "${SECRET_NAMESPACE}" --dry-run=client -o yaml |
      kc label --local -f - "${OWNER_LABEL}=${OWNER_VALUE}" -o yaml |
      kc apply -f - >/dev/null
  fi
  [[ "${secret_state}" == absent ]] && SECRET_MADE_SECRET=1
  if [[ "${DUMMY}" == 1 ]]; then
    # Fixed dummy values, not credentials: arguments are fine.
    local literals=() pair
    for pair in "${DUMMY_VALUES[@]}"; do literals+=("--from-literal=${pair}"); done
    kc -n "${SECRET_NAMESPACE}" create secret generic "${SECRET_NAME}" \
      "${literals[@]}" --dry-run=client -o yaml |
      kc label --local -f - "${OWNER_LABEL}=${OWNER_VALUE}" -o yaml |
      kc apply -f - >/dev/null
  else
    # The key goes through pipes only: never an argument, a file or a log line.
    printf '%s' "${ANTHROPIC_API_KEY}" |
      kc -n "${SECRET_NAMESPACE}" create secret generic "${SECRET_NAME}" \
        --from-file="${SECRET_KEY}"=/dev/stdin --dry-run=client -o yaml |
      kc label --local -f - "${OWNER_LABEL}=${OWNER_VALUE}" -o yaml |
      kc apply -f - >/dev/null
  fi
  if [[ "${current}" != "${wanted}" ]]; then
    log "letting atespace ${ATESPACE} resolve Secrets in ${SECRET_NAMESPACE}"
    SECRET_OLD_POLICY="${current}"
    SECRET_CHANGED_POLICY=1
    install_grant
    kc -n ate-system rollout restart deployment/k8s-credential-provider >/dev/null
    kc -n ate-system rollout status deployment/k8s-credential-provider --timeout=5m
  fi
  SECRET_DONE=1
  if [[ "${DUMMY}" == 1 ]]; then
    set_env_line DAD_SUBSTRATE_KIND_DUMMY_SECRET "${SECRET_NAMESPACE}/${SECRET_NAME}"
    log "the dummy Secret is ${SECRET_NAMESPACE}/${SECRET_NAME}; delete it with $0 secret-delete --dummy"
  else
    set_env_line DAD_SUBSTRATE_KIND_ANTHROPIC_SECRET "${SECRET_NAMESPACE}/${SECRET_NAME}/${SECRET_KEY}"
    log "the Secret is ${SECRET_NAMESPACE}/${SECRET_NAME} (key ${SECRET_KEY}); delete it with $0 secret-delete"
  fi
}

# Undo `secret`, touching only what it made: its labelled Secret (by UID),
# the grant it recorded as its own when the policy still reads exactly that
# and no Secret is left to use it, and its labelled namespace once nothing
# else is in it. Safe to run when
# `secret` refused or never ran.
cmd_secret_delete() {
  require_owned_cluster "delete a Secret from"
  local current ns_state own_state left=""
  ns_state="$(ownership "namespace/${SECRET_NAMESPACE}" "")" || die "cannot read namespace ${SECRET_NAMESPACE}"
  if [[ "${ns_state}" != absent ]]; then
    # Read before anything is deleted: not knowing is not the same as absent.
    own_state="$(ownership "secret/${SECRET_NAME}" "${SECRET_NAMESPACE}")" ||
      die "cannot read Secret ${SECRET_NAMESPACE}/${SECRET_NAME}; nothing was changed, run this again"
    # The Secrets that stay, whoever made them: each may still use the grant.
    left="$(kc -n "${SECRET_NAMESPACE}" get secrets -o name)" ||
      die "cannot list the Secrets in ${SECRET_NAMESPACE}, which may still use the grant; nothing was changed, run this again"
    if [[ "${own_state}" == ours ]]; then
      left="$(grep -v -x -e "secret/${SECRET_NAME}" <<<"${left}" || true)"
      delete_owned_secret
      log "deleted Secret ${SECRET_NAMESPACE}/${SECRET_NAME}"
    elif [[ "${own_state}" == foreign ]]; then
      log "left Secret ${SECRET_NAMESPACE}/${SECRET_NAME} alone: this script did not create it"
    fi
  fi
  current="$(read_policy_owner)"
  local granted_by="${current%%|*}"
  current="${current#*|}"
  if [[ "${current}" == "$(secret_policy)" && "${granted_by}" != "${OWNER_VALUE}" ]]; then
    log "left atespace ${ATESPACE}'s grant to ${SECRET_NAMESPACE} (ate-system/${POLICY_CONFIGMAP}) alone: this script did not install it"
  elif [[ "${current}" == "$(secret_policy)" && -n "${left}" ]]; then
    log "kept atespace ${ATESPACE}'s grant to ${SECRET_NAMESPACE}, which may still be used by $(tr '\n' ' ' <<<"${left}")"
  elif [[ "${current}" == "$(secret_policy)" ]]; then
    write_policy "policies: []"
    kc -n ate-system rollout restart deployment/k8s-credential-provider >/dev/null
    log "removed atespace ${ATESPACE}'s grant to ${SECRET_NAMESPACE}"
  elif grep -q -- "- atespace: ${ATESPACE}\$" <<<"${current}"; then
    log "left the credential provider's namespace policy (ate-system/${POLICY_CONFIGMAP}) as it is: it changed since this script wrote it; remove atespace ${ATESPACE}'s entry yourself"
  fi
  if [[ "${ns_state}" == ours ]]; then
    delete_owned_namespace "${SECRET_NAMESPACE}"
  elif [[ "${ns_state}" == foreign ]]; then
    log "left namespace ${SECRET_NAMESPACE} alone: this script did not create it"
  fi
  if [[ "${DUMMY}" == 1 ]]; then unset_env_line DAD_SUBSTRATE_KIND_DUMMY_SECRET; else unset_env_line DAD_SUBSTRATE_KIND_ANTHROPIC_SECRET; fi
}

# The stub upstream's code: logs each request's credential headers (dummy
# values only) as one JSON line, and answers 401 so nothing mistakes it for a
# provider. A path through /model/ gets a canned model reply (model.js beside
# it, scripts/substrate-stub-model.js), and one through fixture.git: with the dummy git
# credential it serves a one-commit repository over git's smart HTTP, pushes
# included, whose commit the test makes again on its side (same content, author and dates).
STUB_JS='const http = require("http");
const { execSync, spawn } = require("child_process");
const zlib = require("zlib");
const model = require("./model.js");
// The body as text; one in an encoding this node cannot undo reads as empty.
const plain = (q, body) => {
  const undo = { gzip: zlib.gunzipSync, br: zlib.brotliDecompressSync, zstd: zlib.zstdDecompressSync };
  try { return (q.headers["content-encoding"] ? undo[q.headers["content-encoding"]](body) : body).toString(); }
  catch { return ""; }
};
execSync(`rm -rf /tmp/git && mkdir -p /tmp/git/fixture && cd /tmp/git/fixture &&
  git init -q -b main && echo pushed > pushed.txt && git add pushed.txt && git commit -q -m fixture &&
  git config http.receivepack true`,
  { env: { ...process.env, HOME: "/tmp", GIT_AUTHOR_NAME: "DOT Deck", GIT_COMMITTER_NAME: "DOT Deck",
    GIT_AUTHOR_EMAIL: "dot-deck@example.invalid", GIT_COMMITTER_EMAIL: "dot-deck@example.invalid",
    GIT_AUTHOR_DATE: "1700000000 +0000", GIT_COMMITTER_DATE: "1700000000 +0000" } });
function git(q, r, path, query) {
  const child = spawn("git", ["http-backend"], { env: { ...process.env, HOME: "/tmp",
    GIT_PROJECT_ROOT: "/tmp/git", GIT_HTTP_EXPORT_ALL: "1", PATH_INFO: "/fixture/.git" + path,
    QUERY_STRING: query || "", REQUEST_METHOD: q.method, CONTENT_TYPE: q.headers["content-type"] || "",
    HTTP_CONTENT_ENCODING: q.headers["content-encoding"] || "", GIT_PROTOCOL: q.headers["git-protocol"] || "" },
    stdio: ["pipe", "pipe", "inherit"] });
  child.stdin.on("error", () => {});
  q.pipe(child.stdin);
  const out = [];
  child.stdout.on("data", (d) => out.push(d));
  child.on("close", () => {
    const all = Buffer.concat(out), end = all.indexOf("\r\n\r\n");
    const head = Object.fromEntries(all.subarray(0, end).toString().split("\r\n").map((l) => l.split(/: */, 2)));
    const status = parseInt(head.Status || "200", 10);
    delete head.Status;
    r.writeHead(status, head);
    r.end(all.subarray(end + 4));
  });
}
http.createServer((q, r) => {
  const repo = /^[^?]*\/fixture\.git(\/[^?]*)(?:\?(.*))?$/.exec(q.url);
  if (repo && q.headers["authorization"] === "Basic RFVNTVktR0lULUlOSkVDVEVE") {
    console.log(JSON.stringify({ method: q.method, host: q.headers.host, url: q.url, authorization: q.headers["authorization"] }));
    return git(q, r, repo[1], repo[2]);
  }
  const parts = [];
  q.on("data", (d) => parts.push(d));
  q.on("end", () => {
    const h = q.headers, body = plain(q, Buffer.concat(parts));
    // Which tasks of a test the request carries, and in how many turns.
    const tasks = body.match(/KIND-TASK-[A-Z]+/g);
    console.log(JSON.stringify({ method: q.method, host: h.host, url: q.url,
      "x-api-key": h["x-api-key"], "api-key": h["api-key"], authorization: h["authorization"], "anthropic-beta": h["anthropic-beta"],
      "x-goog-api-key": h["x-goog-api-key"], tasks: tasks ? [...new Set(tasks)] : undefined, given: tasks ? model.given(body) : undefined }));
    if (q.url.includes("/model/")) return model(q, body, r);
    r.writeHead(401, { "content-type": "application/json" });
    r.end(JSON.stringify({ error: { type: "authentication_error", message: "dot-agent-deck stub: not a provider" } }));
  });
}).listen(8080, () => console.log("stub listening on 8080"));'

STUB_MODEL_JS="$(dirname "${BASH_SOURCE[0]}")/substrate-stub-model.js"

# The stub's objects, as kind/name.
stub_objects() {
  local host
  printf '%s\n' deployment/stub configmap/stub
  for host in "${STUB_HOSTS[@]}"; do printf 'service/%s\n' "${host}"; done
}

# Deploy the stub upstream in its own labelled namespace, from the agent
# image (it has node), with a Service per credential host. Each object
# carries the script's label, and one someone else put under its name is
# refused before anything is applied.
cmd_stub() {
  require_owned_cluster "deploy the stub in"
  local image ns_state host object state code
  code="$(cat - "${STUB_MODEL_JS}" <<<"${STUB_JS}" | sha256sum | cut -d' ' -f1)"
  # `|| true`: with no such line the message below says what to run.
  image="$(grep '^DAD_SUBSTRATE_KIND_IMAGE=' "${ENV_FILE}" | cut -d= -f2- || true)"
  [[ -n "${image}" ]] || die "the env file names no agent image; run $0 image first"
  ns_state="$(ownership "namespace/${STUB_NAMESPACE}" "")" || die "cannot read namespace ${STUB_NAMESPACE}"
  [[ "${ns_state}" != foreign ]] || die "namespace ${STUB_NAMESPACE} exists and this script did not create it; nothing was created"
  if [[ "${ns_state}" == ours ]]; then
    while read -r object; do
      state="$(ownership "${object}" "${STUB_NAMESPACE}")" || die "cannot read ${object} in namespace ${STUB_NAMESPACE}; nothing was created"
      [[ "${state}" != foreign ]] ||
        die "${object} in namespace ${STUB_NAMESPACE} exists and this script did not create it (no ${OWNER_LABEL}=${OWNER_VALUE} label); nothing was changed"
    done < <(stub_objects)
  fi
  kc create namespace "${STUB_NAMESPACE}" --dry-run=client -o yaml |
    kc label --local -f - "${OWNER_LABEL}=${OWNER_VALUE}" -o yaml |
    kc apply -f - >/dev/null
  kc -n "${STUB_NAMESPACE}" create configmap stub --from-literal=stub.js="${STUB_JS}" --from-file=model.js="${STUB_MODEL_JS}" --dry-run=client -o yaml |
    kc label --local -f - "${OWNER_LABEL}=${OWNER_VALUE}" -o yaml |
    kc apply -f - >/dev/null
  kc label --local -f - "${OWNER_LABEL}=${OWNER_VALUE}" -o yaml <<YAML | kc apply -f - >/dev/null
apiVersion: apps/v1
kind: Deployment
metadata: {name: stub, namespace: ${STUB_NAMESPACE}}
spec:
  replicas: 1
  selector: {matchLabels: {app: dad-stub}}
  template:
    metadata:
      labels: {app: dad-stub}
      # The stub reads its code once, so a change to it starts a new pod.
      annotations: {dot-agent-deck/stub-code: "${code}"}
    spec:
      containers:
      - name: stub
        image: ${image}
        command: ["node", "/stub/stub.js"]
        ports: [{containerPort: 8080}]
        volumeMounts: [{name: stub, mountPath: /stub}]
      volumes: [{name: stub, configMap: {name: stub}}]
YAML
  for host in "${STUB_HOSTS[@]}"; do
    kc label --local -f - "${OWNER_LABEL}=${OWNER_VALUE}" -o yaml <<YAML | kc apply -f - >/dev/null
apiVersion: v1
kind: Service
metadata: {name: ${host}, namespace: ${STUB_NAMESPACE}}
spec:
  selector: {app: dad-stub}
  ports: [{port: 80, targetPort: 8080}]
YAML
  done
  kc -n "${STUB_NAMESPACE}" rollout status deployment/stub --timeout=5m
  set_env_line DAD_SUBSTRATE_KIND_STUB "${STUB_NAMESPACE}.svc.cluster.local"
  log "the stub runs in ${STUB_NAMESPACE}; its log: kubectl -n ${STUB_NAMESPACE} logs deployment/stub; delete it with $0 stub-delete"
}

# Delete the stub: only the objects this script labelled, and its namespace
# once nothing else is in it.
cmd_stub_delete() {
  require_owned_cluster "delete the stub from"
  local ns_state object name
  ns_state="$(ownership "namespace/${STUB_NAMESPACE}" "")" || die "cannot read namespace ${STUB_NAMESPACE}"
  case "${ns_state}" in
    ours)
      while read -r object; do
        name="${object#*/}"
        case "${object}" in
          deployment/*) delete_owned "${STUB_NAMESPACE}" deployment "${name}" "/apis/apps/v1/namespaces/${STUB_NAMESPACE}/deployments/${name}" ;;
          configmap/*) delete_owned "${STUB_NAMESPACE}" configmap "${name}" "/api/v1/namespaces/${STUB_NAMESPACE}/configmaps/${name}" ;;
          service/*) delete_owned "${STUB_NAMESPACE}" service "${name}" "/api/v1/namespaces/${STUB_NAMESPACE}/services/${name}" ;;
        esac
      done < <(stub_objects)
      # What the cluster made for them goes after them: pods, then each
      # Service's endpoints. Anything else in the list is someone's.
      kc -n "${STUB_NAMESPACE}" wait --for=delete pod -l app=dad-stub --timeout=2m >/dev/null 2>&1 || true
      for _ in {1..20}; do
        grep -qE '^(pod|replicaset\.apps|endpoints|endpointslice\.discovery\.k8s\.io)/' <<<"$(namespace_others "${STUB_NAMESPACE}")" || break
        sleep 1
      done
      delete_owned_namespace "${STUB_NAMESPACE}"
      log "deleted the stub from ${STUB_NAMESPACE}"
      ;;
    foreign) log "left namespace ${STUB_NAMESPACE} alone: this script did not create it" ;;
  esac
  unset_env_line DAD_SUBSTRATE_KIND_STUB
}

case "${1:-}" in
  up) cmd_up ;;
  down) shift; cmd_down "$@" ;;
  status) cmd_status ;;
  env) [[ -f "${ENV_FILE}" ]] || die "no env file at ${ENV_FILE}; run up first"; grep -v '^#' "${ENV_FILE}" ;;
  image) shift; cmd_image "$@" ;;
  workerpool) cmd_workerpool ;;
  secret | secret-delete)
    if [[ "${2:-}" == "--dummy" ]]; then
      DUMMY=1
      SECRET_NAME="${DUMMY_SECRET_NAME}"
    elif [[ -n "${2:-}" ]]; then
      die "usage: $0 $1 [--dummy]"
    fi
    if [[ "$1" == secret ]]; then cmd_secret; else cmd_secret_delete; fi
    ;;
  stub) cmd_stub ;;
  cluster-dir)
    [[ -n "${2:-}" ]] || die "usage: $0 cluster-dir <dir>"
    cmd_cluster_dir "$2"
    ;;
  stub-delete) cmd_stub_delete ;;
  helm) cmd_helm ;;
  -h | --help | help) sed -n '2,/^# docs\/develop/p' "$0" | sed 's/^# \{0,1\}//' ;;
  *) die "usage: $0 up|down [--purge]|status|env|image|workerpool|secret [--dummy]|secret-delete [--dummy]|stub|stub-delete|cluster-dir <dir>|helm" ;;
esac

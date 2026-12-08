#!/usr/bin/env bash
#
# A local KinD cluster with Agent Substrate on it, pinned to the version the
# deck is tested against (PRD #2662). Developer tooling only: nothing in CI
# runs it, and the deck never installs Substrate for a user.
#
# Usage: scripts/substrate-kind.sh up|down|status|env|atespace <name>
#
#   up        create the cluster (unless it exists), install Substrate with its
#             own installer, build the gVisor worker image, expose the control
#             API and the router to this machine, create the test atespace,
#             and write the env file the deck's KinD-backed test reads
#   down      delete the cluster, its kubeconfig and env file (the downloaded
#             tools and the Substrate checkout stay, as a cache; --purge
#             removes them too)
#   status    say whether the cluster exists and print the env file
#   env       print the env file
#   atespace  create another atespace in the cluster
#
# Configured through the environment:
#   DAD_SUBSTRATE_KIND_CLUSTER   cluster name (default: dad-substrate-2662)
#   DAD_SUBSTRATE_KIND_DIR       where tools, the Substrate checkout, the
#                                kubeconfig and the env file live (default:
#                                <checkout>/.substrate-kind, gitignored). Must
#                                be disk-backed: never /tmp or a tmpfs
#                                (CLAUDE.md rule 14).
#   DAD_SUBSTRATE_ATESPACE       the atespace `up` creates (default: dad-kind)
#   KIND_REGISTRY_PORT           the local registry's port (default: 5001)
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

kind_sha256() {
  case "$1" in
    linux-amd64) echo aee6151561422756b764a4ae28e7f44cda5af5a9eead3cc9985112b1de8d8e0d ;;
    linux-arm64) echo 20022bee6cfcd5086cb7234d218e3454e6090022f2a8f55d1fa7fcf42c3867a2 ;;
    darwin-amd64) echo 5a99f26f57246dc9319dd294803313197a0f34d33c525b3ea8b655db5916ece0 ;;
    darwin-arm64) echo 0c8c7dbe5e23594a198b786c4bc13dacc101fa6196b0cb0b23a1ca44e61f4b4f ;;
    *) return 1 ;;
  esac
}

kubectl_sha256() {
  case "$1" in
    linux-amd64) echo 6129359f4e1f3848a5572ccb0b26cf28b8ca08cef38c95a765b2f64a2c961a2f ;;
    linux-arm64) echo 922df28df248cc00a9e025f947704f1d1482de64ece54cfe57e61f19eaf1eef3 ;;
    darwin-amd64) echo d5276c0f4fde77fc446070290f345944a7f1fda153df6b960e5fde93b7a9bccd ;;
    darwin-arm64) echo 583beedaebe422e71d3f1a96acef8b1fef86ea2f09a45ad01aa6c9ce287c1380 ;;
    *) return 1 ;;
  esac
}

# The NodePorts the control API and the router's CONNECT-TLS listener are
# exposed on. Each KinD cluster has its own node address, so two clusters do
# not collide on them.
API_NODE_PORT=30443
ROUTER_NODE_PORT=30844
# The router identity a daemon outside the cluster presents. The install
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
CONTEXT="kind-${CLUSTER}"

log() { printf '[substrate-kind] %s\n' "$*" >&2; }
die() { printf '[substrate-kind] error: %s\n' "$*" >&2; exit 1; }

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
  local ip
  ip="$(node_ip)"
  [[ -n "${ip}" ]] || die "could not read ${CLUSTER}-control-plane's address on the kind network"
  cat >"${ENV_FILE}" <<EOF
# Written by scripts/substrate-kind.sh up. No secret is in this file: the
# kubeconfig it names holds the cluster's admin credentials and stays beside it.
DAD_SUBSTRATE_KIND_CLUSTER=${CLUSTER}
DAD_SUBSTRATE_KIND_KUBECONFIG=${KUBECONFIG}
DAD_SUBSTRATE_KIND_CONTEXT=${CONTEXT}
DAD_SUBSTRATE_KIND_CONTROL_API=${ip}:${API_NODE_PORT}
DAD_SUBSTRATE_KIND_ROUTER=${ip}:${ROUTER_NODE_PORT}
DAD_SUBSTRATE_KIND_ATESPACE=${ATESPACE}
DAD_SUBSTRATE_KIND_SUBSTRATE_VERSION=${SUBSTRATE_VERSION}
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
  refuse_tmpfs
  ensure_tools
  ensure_source
  if cluster_exists; then
    log "cluster ${CLUSTER} exists; refreshing its kubeconfig"
    kind export kubeconfig --name "${CLUSTER}" >/dev/null
  else
    log "creating cluster ${CLUSTER} with Substrate's hack/create-kind-cluster.sh"
    (cd "${SRC}" && KIND_CLUSTER_NAME="${CLUSTER}" hack/create-kind-cluster.sh)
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
  cmd_status
}

cmd_down() {
  local purge=false
  [[ "${1:-}" == "--purge" ]] && purge=true
  export PATH="${BIN}:${PATH}"
  if command -v kind >/dev/null 2>&1 && cluster_exists; then
    log "deleting cluster ${CLUSTER}"
    kind delete cluster --name "${CLUSTER}"
  else
    log "no cluster named ${CLUSTER}"
  fi
  rm -f "${KUBECONFIG}" "${ENV_FILE}"
  # The local registry is shared by every Substrate KinD cluster on this
  # machine (its name is fixed by Substrate's script), so it goes only with
  # the last one, and only when Substrate's script created it.
  if command -v kind >/dev/null 2>&1 && [[ -z "$(kind get clusters 2>/dev/null)" ]] &&
    [[ "$(docker inspect --format '{{index .Config.Labels "created-by"}}' kind-registry 2>/dev/null || true)" == "agent-substrate" ]]; then
    log "no KinD cluster is left; deleting the kind-registry container"
    docker rm -f kind-registry >/dev/null
  fi
  if [[ "${purge}" == true ]]; then
    log "removing ${BIN} and ${SRC}"
    rm -rf "${BIN}" "${SRC}"
  fi
}

cmd_status() {
  export PATH="${BIN}:${PATH}"
  if command -v kind >/dev/null 2>&1 && cluster_exists; then
    echo "cluster ${CLUSTER}: running"
    kubectl --context "${CONTEXT}" -n ate-system get deploy,ds 2>/dev/null || true
  else
    echo "cluster ${CLUSTER}: not found"
  fi
  if [[ -f "${ENV_FILE}" ]]; then
    echo "env file: ${ENV_FILE}"
    grep -v '^#' "${ENV_FILE}"
  fi
}

case "${1:-}" in
  up) cmd_up ;;
  down) shift; cmd_down "$@" ;;
  status) cmd_status ;;
  env) [[ -f "${ENV_FILE}" ]] || die "no env file at ${ENV_FILE}; run up first"; grep -v '^#' "${ENV_FILE}" ;;
  atespace)
    [[ -n "${2:-}" ]] || die "usage: $0 atespace <name>"
    ensure_tools
    ensure_source
    ensure_atespace "$2"
    ;;
  -h | --help | help) sed -n '2,33p' "$0" | sed 's/^# \{0,1\}//' ;;
  *) die "usage: $0 up|down [--purge]|status|env|atespace <name>" ;;
esac

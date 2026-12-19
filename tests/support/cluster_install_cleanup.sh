# The body of a KinD install test's cleanup script (tests/support/cluster_install.rs),
# after the variables it writes before it: BIN KC CTX NS NAME ATESPACE SPIFFE LOCK.
#
# Each step tolerates what is already gone, so the script can run again. A read
# that fails, or that answers something this script cannot parse, is a failure,
# never taken for absence: the script then exits non-zero, so the test keeps it
# to run again by hand, and the test fails. The router's allow-list and the
# credential provider's policy are shared by every deck on the cluster: they are
# changed under a lock that every KinD install test on this machine takes, and
# each change carries a JSON-patch test of the exact value it read, so a change
# someone else made since is never overwritten.
export PATH="${BIN}:${PATH}"
k() { kubectl --request-timeout=60s --kubeconfig "${KC}" --context "${CTX}" "$@"; }
ate() { timeout 120 kubectl-ate --kubeconfig "${KC}" --context "${CTX}" "$@"; }
hm() { timeout 600 helm --kubeconfig "${KC}" --kube-context "${CTX}" --namespace "${NS}" "$@"; }
status=0
fail() {
  echo "cleanup: $*" >&2
  status=1
}
# The names of the items under key $1 of the JSON object on stdin.
names() {
  python3 -c 'import json, sys
items = json.load(sys.stdin).get(sys.argv[1], [])
print(" ".join(item["metadata"]["name"] for item in items))' "$1"
}
# present, absent, or "unknown: <why>".
atespace_state() {
  local err
  if err="$(ate get atespace "${ATESPACE}" 2>&1 >/dev/null)"; then
    echo present
  elif [[ "${err}" == *"code = NotFound"* ]]; then
    echo absent
  else
    echo "unknown: ${err}"
  fi
}

# The router's allow-list entry: done, or a failure said.
remove_router_entry() {
  local attempt deployment patch
  for attempt in 1 2 3 4 5; do
    deployment="$(k -n ate-system get deployment atenet-router -o json)" ||
      { fail "the router's Deployment could not be read"; return; }
    patch="$(python3 -c 'import json, sys
args = json.load(sys.stdin)["spec"]["template"]["spec"]["containers"][0].get("args", [])
value = "--ingress-allowed-spiffe-ids=" + sys.argv[1]
if value in args:
    path = "/spec/template/spec/containers/0/args/%d" % args.index(value)
    print(json.dumps([{"op": "test", "path": path, "value": value}, {"op": "remove", "path": path}]))' "${SPIFFE}" <<<"${deployment}")" ||
      { fail "the router's Deployment could not be parsed"; return; }
    [[ -z "${patch}" ]] && return
    if k -n ate-system patch deployment atenet-router --type json --patch "${patch}" >/dev/null; then
      k -n ate-system rollout status deployment/atenet-router --timeout=300s >/dev/null ||
        fail "the router did not roll out without ${SPIFFE}"
      return
    fi
    echo "cleanup: the router's allow-list changed while it was edited (attempt ${attempt}); reading it again" >&2
  done
  fail "the router's allow-list still holds ${SPIFFE}: it changed under each of 5 attempts"
}

# The credential provider's policy entry: done, or a failure said.
remove_policy_entry() {
  local attempt configmap patch
  for attempt in 1 2 3 4 5; do
    configmap="$(k -n ate-system get configmap k8s-credential-provider-namespace-policy -o json)" ||
      { fail "the credential provider's namespace policy could not be read"; return; }
    patch="$(python3 -c 'import json, sys
text = json.load(sys.stdin).get("data", {}).get("namespace-policy.yaml")
atespace = sys.argv[1]
if text is None:
    sys.exit(0)
out, skip, changed = [], False, False
for line in text.split("\n"):
    if line.strip() == "- atespace: " + atespace:
        skip, changed = True, True
        continue
    if skip and line.startswith(" ") and not line.lstrip().startswith("- atespace:"):
        continue
    skip = False
    out.append(line)
new = "\n".join(out)
if new.strip() == "policies:":
    new = "policies: []"
path = "/data/namespace-policy.yaml"
if changed:
    print(json.dumps([{"op": "test", "path": path, "value": text}, {"op": "replace", "path": path, "value": new}]))' "${ATESPACE}" <<<"${configmap}")" ||
      { fail "the credential provider's namespace policy could not be parsed"; return; }
    [[ -z "${patch}" ]] && return
    if k -n ate-system patch configmap k8s-credential-provider-namespace-policy --type json --patch "${patch}" >/dev/null; then
      k -n ate-system rollout restart deployment/k8s-credential-provider >/dev/null ||
        fail "the credential provider could not be restarted"
      k -n ate-system rollout status deployment/k8s-credential-provider --timeout=300s >/dev/null ||
        fail "the credential provider did not roll out without atespace ${ATESPACE}'s entry"
      return
    fi
    echo "cleanup: the credential provider's policy changed while it was edited (attempt ${attempt}); reading it again" >&2
  done
  fail "the credential provider's policy still holds atespace ${ATESPACE}'s entry: it changed under each of 5 attempts"
}

# The deck first, so nothing starts another actor; its agents keep running.
if releases="$(hm list --filter "^${NAME}\$" --short)"; then
  if [[ -n "${releases}" ]]; then
    hm uninstall "${NAME}" --wait --timeout 5m >/dev/null || fail "helm uninstall ${NAME} failed"
  fi
else
  fail "the Helm releases in namespace ${NS} could not be listed"
fi

if [[ -n "${ATESPACE}" ]]; then
  # The deck's actors, its templates (Substrate refuses to delete an atespace
  # that holds one), then its atespace.
  state="$(atespace_state)"
  case "${state}" in
    present)
      emptied=0
      for _ in $(seq 1 60); do
        json="$(ate get actors -a "${ATESPACE}" -o json)" ||
          { fail "the actors of atespace ${ATESPACE} could not be listed"; break; }
        list="$(names actors <<<"${json}")" ||
          { fail "the actor list of atespace ${ATESPACE} could not be parsed"; break; }
        [[ -z "${list}" ]] && { emptied=1; break; }
        for n in ${list}; do ate delete actor "${n}" -a "${ATESPACE}" >/dev/null 2>&1 || true; done
        sleep 2
      done
      if [[ "${emptied}" == 1 ]]; then
        if json="$(ate get actor-templates -a "${ATESPACE}" -o json)" &&
          list="$(names actorTemplates <<<"${json}")"; then
          for t in ${list}; do
            ate delete actor-template "${t}" -a "${ATESPACE}" >/dev/null || fail "actor template ${t} could not be deleted"
          done
        else
          fail "the actor templates of atespace ${ATESPACE} could not be listed"
        fi
        for _ in $(seq 1 30); do
          ate delete atespace "${ATESPACE}" >/dev/null 2>&1 && break
          sleep 2
        done
        state="$(atespace_state)"
        case "${state}" in
          absent) ;;
          present) fail "atespace ${ATESPACE} remains" ;;
          *) fail "whether atespace ${ATESPACE} remains could not be read: ${state#unknown: }" ;;
        esac
      else
        fail "atespace ${ATESPACE} still holds actors, so it was not deleted"
      fi
      ;;
    absent) ;;
    *) fail "atespace ${ATESPACE} could not be read: ${state#unknown: }" ;;
  esac

  # The objects every deck on the cluster shares, one KinD run at a time.
  mkdir -p "$(dirname "${LOCK}")"
  exec 9>>"${LOCK}"
  if flock -w 900 9; then
    remove_router_entry
    remove_policy_entry
    flock -u 9
  else
    fail "another KinD run held ${LOCK} for 15 minutes, so the router's allow-list and the credential provider's policy were not cleaned"
  fi
  exec 9>&-

  # The roles the owner's step 5 and the certificate test made there.
  k -n ate-system delete role,rolebinding "${ATESPACE}-policy-read" "${ATESPACE}-cert-grant" --ignore-not-found >/dev/null ||
    fail "the deck's roles in ate-system could not be deleted"
fi
k delete namespace "${NS}" --ignore-not-found --wait=true --timeout=300s >/dev/null ||
  fail "namespace ${NS} could not be deleted"
exit "${status}"

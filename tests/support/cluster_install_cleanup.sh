# The body of a KinD install test's cleanup script (tests/support/cluster_install.rs),
# after the variables it writes before it: BIN KC CTX NS NAME ATESPACE SPIFFE
# LOCK PENDING.
#
# Each step tolerates what is already gone, so the script can run again. A read
# that fails, or that answers something this script cannot parse, is a failure,
# never taken for absence: the script then exits non-zero, so the test keeps it
# to run again by hand, and the test fails.
#
# The router's allow-list and the credential provider's policy are shared by
# every deck on the cluster. The install records exactly what it added to each,
# in files named from PENDING: <PENDING>.router-entry (the router argument) and
# <PENDING>.policy-entry (the policy entry's bytes). This script takes out
# exactly that, never anything else: when the recorded bytes are not in the
# object as they were written, or are not a whole policy entry there (one
# extended since the install), it changes nothing and fails, saying what to
# check by hand. Each change carries a JSON-patch test of the exact value it
# read, so a change someone else made since is never overwritten, and is made
# under a lock that every KinD install test on this machine takes, in a
# directory private to this user. A record is deleted once its change is made;
# a change is also recorded in <PENDING>.router-pending or .policy-pending
# until the router has rolled out, or the provider has restarted, with it, so
# a run after one that failed there finishes it.
#
# The test runs this script with CLEANUP_ASK=1, and then checks each change to
# the policy with a YAML decoder before it is made: the script writes the
# policy before and after the change to <PENDING>.policy-plan, prints
# "cleanup-check <that file>" on its standard output and makes the change only
# when the test answers "ok" on its standard input. A run by hand does not
# check it.
export PATH="${BIN}:${PATH}"
# Asked and answered on descriptors of their own, so no other command reads
# the test's answers or holds its end of the question open.
if [[ "${CLEANUP_ASK:-}" == 1 ]]; then
  exec {asks}>&1 {answers}<&0 >/dev/null </dev/null
fi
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

# The recorded changes' removal and the lock's checks:
#   grants router RECORD SPIFFE   < Deployment JSON
#   grants policy RECORD PLAN     < ConfigMap JSON
#       print the JSON patch that takes out exactly what RECORD holds, or
#       nothing when it is not there; exit 3 when the object holds it in any
#       other form (the router), or does not hold it byte for byte as a whole
#       entry (the policy, whose PLAN file then gets the policy before and
#       after).
#   grants lock PATH
#       make PATH's directory, private to this user, or refuse one that is
#       not; open PATH without following a symbolic link or waiting on a FIFO,
#       refuse anything but a file of this user's, and lock that descriptor,
#       waiting up to fifteen minutes. Then print "taken" and hold the lock
#       until no one reads its output any more.
GRANTS_PY="$(
  cat <<'PY'
import fcntl, json, os, re, select, stat, sys, time

ARGS = "/spec/template/spec/containers/0/args"
POLICY = "/data/namespace-policy.yaml"


def router(document, record, spiffe):
    value = open(record).read()
    args = document["spec"]["template"]["spec"]["containers"][0].get("args", [])
    kept = [arg for arg in args if arg != value]
    if any(spiffe in re.split(r"[=,\s]+", arg) for arg in kept):
        sys.exit(3)
    if len(kept) != len(args):
        return [{"op": "test", "path": ARGS, "value": args}, {"op": "replace", "path": ARGS, "value": kept}]
    return None


def policy(document, record, plan):
    entry = open(record).read()
    text = (document.get("data") or {}).get("namespace-policy.yaml") or ""
    # The entry starts a line ("\n- ..."); it is whole when the document ends
    # after it or the next line starts another entry at the same indent.
    first = entry.lstrip("\n").split("\n")[0]
    indent = first[: len(first) - len(first.lstrip(" "))]
    if not entry.startswith("\n") or not first[len(indent) :].startswith("- "):
        sys.exit(3)
    end = r"(?=\n?\Z|\n" + re.escape(indent) + r"- )"
    found = [m.start() for m in re.finditer(re.escape(entry) + end, text)]
    if len(found) != 1:
        sys.exit(3)
    new = text[: found[0]] + text[found[0] + len(entry) :]
    with open(plan, "w") as f:
        json.dump({"before": text, "after": new}, f)
    return [{"op": "test", "path": POLICY, "value": text}, {"op": "replace", "path": POLICY, "value": new}]


def refuse(why):
    print(why, file=sys.stderr)
    sys.exit(1)


def own_file(st, path):
    if not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid():
        refuse("%s is not a file of this user's" % path)


def lock(path):
    directory = os.path.dirname(path)
    try:
        os.mkdir(directory, 0o700)
    except FileExistsError:
        pass
    st = os.lstat(directory)
    if stat.S_ISLNK(st.st_mode):
        refuse("%s is a symbolic link" % directory)
    if not stat.S_ISDIR(st.st_mode) or st.st_uid != os.getuid():
        refuse("%s is not a directory of this user's" % directory)
    if st.st_mode & 0o022:
        refuse("others can write to %s" % directory)
    try:
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    except OSError as e:
        refuse("%s could not be opened: %s" % (path, e.strerror))
    own_file(os.fstat(fd), path)
    deadline = time.monotonic() + 900
    while True:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            break
        except BlockingIOError:
            if time.monotonic() > deadline:
                refuse("another KinD run held %s for 15 minutes" % path)
            time.sleep(1)
    print("taken", flush=True)
    # A pipe whose reader is gone reports an error to poll.
    watch = select.poll()
    watch.register(1, 0)
    watch.poll()


command = sys.argv[1]
try:
    if command == "lock":
        lock(sys.argv[2])
    else:
        edit = router if command == "router" else policy
        patch = edit(json.load(sys.stdin), sys.argv[2], sys.argv[3])
        if patch is not None:
            print(json.dumps(patch))
except (ValueError, KeyError, IndexError, TypeError, AttributeError, OSError) as e:
    print("cleanup: %s" % (e,), file=sys.stderr)
    sys.exit(1)
PY
)"
grants() { python3 -c "${GRANTS_PY}" "$@"; }

read_router() { k -n ate-system get deployment atenet-router -o json; }
patch_router() { k -n ate-system patch deployment atenet-router --type json --patch "$1" >/dev/null; }
read_policy() { k -n ate-system get configmap k8s-credential-provider-namespace-policy -o json; }
patch_policy() { k -n ate-system patch configmap k8s-credential-provider-namespace-policy --type json --patch "$1" >/dev/null; }

# Whether a run changed $1 (router or policy) and has not yet seen the
# component run with the change.
pending() { [[ -e "${PENDING}.${1}-pending" ]]; }
unmark() { rm -f "${PENDING}.${1}-pending"; }

# Take the recorded argument out of the router's allow-list (every copy of it:
# two owner runs at once can add it twice). Done when a read finds none left.
remove_router_entry() {
  local record="${PENDING}.router-entry" attempt current patch rc
  [[ -e "${record}" ]] || return 0
  for attempt in 1 2 3 4 5 6; do
    current="$(read_router)" || { fail "the router's Deployment could not be read"; return 1; }
    patch="$(grants router "${record}" "${SPIFFE}" <<<"${current}")"
    rc=$?
    case "${rc}" in
      0) ;;
      3)
        fail "the router's arguments name ${SPIFFE} other than as the argument this install added ($(cat "${record}")), so they were left as they are: take it out of deployment atenet-router's arguments in ate-system by hand, then delete ${record} and run this script again"
        return 1
        ;;
      *)
        fail "the router's Deployment could not be parsed"
        return 1
        ;;
    esac
    if [[ -z "${patch}" ]]; then
      rm -f "${record}"
      return 0
    fi
    ((attempt == 6)) && break
    : >"${PENDING}.router-pending" || { fail "${PENDING}.router-pending could not be written"; return 1; }
    patch_router "${patch}" ||
      echo "cleanup: the router's Deployment changed while it was edited (attempt ${attempt}); reading it again" >&2
  done
  fail "the router's allow-list still holds ${SPIFFE}: it changed under each of 5 attempts"
  return 1
}

# With CLEANUP_ASK=1: whether the test accepts the change to the policy that
# $1 holds (the policy before and after it).
accepted() {
  local answer
  [[ "${CLEANUP_ASK:-}" == 1 ]] || return 0
  echo "cleanup-check ${1}" >&"${asks}"
  if ! IFS= read -r -t 300 answer <&"${answers}"; then
    fail "the test did not answer whether the change to the credential provider's policy may be made, so it was not made"
    return 1
  fi
  [[ "${answer}" == ok ]] && return 0
  fail "the change to the credential provider's policy was refused before it was made, so the policy was left as it is (${answer}): take atespace ${ATESPACE}'s entries out of namespace-policy.yaml in configmap k8s-credential-provider-namespace-policy in ate-system by hand, restart deployment/k8s-credential-provider, then delete ${PENDING}.policy-entry and run this script again"
  return 1
}

# Take the recorded entry out of the credential provider's policy, byte for
# byte, or change nothing.
remove_policy_entry() {
  local record="${PENDING}.policy-entry" plan="${PENDING}.policy-plan" attempt current patch rc
  [[ -e "${record}" ]] || return 0
  for attempt in 1 2 3 4 5; do
    current="$(read_policy)" || { fail "the credential provider's namespace policy could not be read"; return 1; }
    patch="$(grants policy "${record}" "${plan}" <<<"${current}")"
    rc=$?
    case "${rc}" in
      0) ;;
      3)
        fail "the credential provider's policy does not hold the entry this install added (${record}) byte for byte as a whole entry, so it was left as it is: take atespace ${ATESPACE}'s entry out of namespace-policy.yaml in configmap k8s-credential-provider-namespace-policy in ate-system by hand, restart deployment/k8s-credential-provider, then delete ${record} and run this script again"
        return 1
        ;;
      *)
        fail "the credential provider's namespace policy could not be parsed"
        return 1
        ;;
    esac
    accepted "${plan}" || { rm -f "${plan}"; return 1; }
    : >"${PENDING}.policy-pending" || { fail "${PENDING}.policy-pending could not be written"; return 1; }
    if patch_policy "${patch}"; then
      rm -f "${plan}" "${record}" || fail "the records in ${PENDING}.policy-* could not be updated"
      return 0
    fi
    echo "cleanup: the credential provider's policy changed while it was edited (attempt ${attempt}); reading it again" >&2
  done
  rm -f "${plan}"
  fail "the credential provider's policy still holds atespace ${ATESPACE}'s entry: it changed under each of 5 attempts"
  return 1
}

# A change to the router's arguments rolls it out; wait for that.
finish_router() {
  pending router || return 0
  if k -n ate-system rollout status deployment/atenet-router --timeout=300s >/dev/null; then
    unmark router
  else
    fail "the router did not roll out without ${SPIFFE}"
  fi
}

# The provider reads its policy when it starts: restart it, and wait.
finish_provider() {
  pending policy || return 0
  k -n ate-system rollout restart deployment/k8s-credential-provider >/dev/null ||
    { fail "the credential provider could not be restarted"; return; }
  k -n ate-system rollout status deployment/k8s-credential-provider --timeout=300s >/dev/null ||
    { fail "the credential provider did not roll out without atespace ${ATESPACE}'s entry"; return; }
  unmark policy
}

# The lock, in a directory private to this user, held by `grants lock` on the
# descriptor it checked, for as long as this shell reads from it (descriptor
# held): closing that lets go of the lock, and so does this shell's end.
take_lock() {
  local said
  exec {held}< <(grants lock "${LOCK}" 2>&1)
  if IFS= read -r -t 960 said <&"${held}" && [[ "${said}" == taken ]]; then
    return 0
  fi
  exec {held}<&-
  fail "the grant lock ${LOCK} was not taken: ${said:-no answer}"
  return 1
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
  if take_lock; then
    remove_router_entry
    finish_router
    remove_policy_entry
    finish_provider
    exec {held}<&-
  else
    fail "the router's allow-list and the credential provider's policy were not cleaned: the grant lock was not taken"
  fi

  # The roles the owner's step 5 and the certificate test made there.
  k -n ate-system delete role,rolebinding "${ATESPACE}-policy-read" "${ATESPACE}-cert-grant" --ignore-not-found >/dev/null ||
    fail "the deck's roles in ate-system could not be deleted"
fi
k delete namespace "${NS}" --ignore-not-found --wait=true --timeout=300s >/dev/null ||
  fail "namespace ${NS} could not be deleted"
exit "${status}"

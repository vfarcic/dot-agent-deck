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
# every deck on the cluster. They are changed under a lock that every KinD
# install test on this machine takes, in a directory private to this user, and
# each change carries a JSON-patch test of the exact value it read, so a change
# someone else made since is never overwritten. Every grant of the deck's goes,
# in any form the owner's commands or YAML allow; each object is read again
# afterwards, and one that still names the deck fails the script. A change is
# recorded in a file named from PENDING until the router has rolled out, or
# the provider has restarted, with it, so a run after one that failed
# there finishes it even though the grant is already gone.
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

# The grant editor and the lock's checks, in Python's standard library (the
# KinD tooling has no YAML module, so it carries a reader for the YAML a policy
# is written in; a form it does not read is a failure, not absence).
#   grants router-patch SPIFFE    < Deployment JSON
#   grants policy-patch ATESPACE  < ConfigMap JSON
#       print the JSON patch that takes every grant out, or nothing when none
#       is left; exit 3 when the object still names the deck in a form this
#       does not take out, 1 when it cannot be read.
#   grants lock PATH       make PATH's directory, private to this user, or
#                          refuse one that is not; create PATH, never through
#                          a symbolic link.
#   grants lock-held PATH  check that descriptor 9 is PATH, opened.
GRANTS_PY="$(
  cat <<'PY'
import json, os, re, stat, sys

FLAG = "--ingress-allowed-spiffe-ids"
ARGS = "/spec/template/spec/containers/0/args"
POLICY = "/data/namespace-policy.yaml"


class Unsupported(Exception):
    pass


def uncomment(line):
    """The line without its comment; a # inside quotes is kept."""
    out, quote, i = [], None, 0
    while i < len(line):
        c = line[i]
        if quote == "'":
            if c == "'" and line[i + 1 : i + 2] == "'":
                out.append("''")
                i += 2
                continue
            if c == "'":
                quote = None
        elif quote == '"':
            if c == "\\":
                out.append(line[i : i + 2])
                i += 2
                continue
            if c == '"':
                quote = None
        elif c == "#" and (i == 0 or line[i - 1] in " \t"):
            break
        elif c in "'\"" and (i == 0 or line[i - 1] in " \t[{,"):
            quote = c
        out.append(c)
        i += 1
    return "".join(out).rstrip()


def quoted(s, i):
    """The quoted string at s[i], and where it ends."""
    q, j, out = s[i], i + 1, []
    escapes = {'"': '"', "\\": "\\", "/": "/", "n": "\n", "t": "\t", "r": "\r", "0": "\0", " ": " "}
    while j < len(s):
        c = s[j]
        if q == "'" and c == "'":
            if s[j + 1 : j + 2] == "'":
                out.append("'")
                j += 2
                continue
            return "".join(out), j + 1
        if q == '"' and c == "\\":
            e = s[j + 1 : j + 2]
            if e == "u" and re.fullmatch(r"[0-9a-fA-F]{4}", s[j + 2 : j + 6]):
                out.append(chr(int(s[j + 2 : j + 6], 16)))
                j += 6
                continue
            if e not in escapes:
                raise Unsupported("the escape \\" + e)
            out.append(escapes[e])
            j += 2
            continue
        if q == '"' and c == '"':
            return "".join(out), j + 1
        out.append(c)
        j += 1
    raise Unsupported("a quoted string that does not end on its line")


def plain(s):
    if s in ("", "~", "null", "Null", "NULL"):
        return None
    if s in ("true", "True", "TRUE"):
        return True
    if s in ("false", "False", "FALSE"):
        return False
    if re.fullmatch(r"[-+]?[0-9]+", s):
        return int(s)
    if re.fullmatch(r"[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?", s):
        return float(s)
    return s


def skip(s, i):
    while i < len(s) and s[i] == " ":
        i += 1
    return i


def flow(s, i):
    """The flow node at s[i] ([...], {...} or a scalar), and where it ends."""
    i = skip(s, i)
    c = s[i : i + 1]
    if c in ("[", "{"):
        close = "]" if c == "[" else "}"
        result = [] if c == "[" else {}
        i = skip(s, i + 1)
        while s[i : i + 1] != close:
            if c == "[":
                value, i = flow(s, i)
                result.append(value)
            else:
                key, i = flow_scalar(s, i, True)
                i = skip(s, i)
                if s[i : i + 1] != ":" or key in result:
                    raise Unsupported("a flow mapping: " + s)
                result[key], i = flow(s, i + 1)
            i = skip(s, i)
            if s[i : i + 1] == ",":
                i = skip(s, i + 1)
            elif s[i : i + 1] != close:
                raise Unsupported("a flow collection that does not end on its line: " + s)
        return result, i + 1
    return flow_scalar(s, i)


def flow_scalar(s, i, key=False):
    if i >= len(s) or s[i] in "]},&*!|>%@`":
        raise Unsupported("a flow collection: " + s)
    if s[i] in "'\"":
        return quoted(s, i)
    j = i
    while j < len(s) and s[j] not in ",[]{}" and not (s[j] == ":" and s[j + 1 : j + 2] in ("", " ", ",", "]", "}")):
        j += 1
    text = s[i:j].strip()
    return (text if key else plain(text)), j


def inline(s):
    """A node written on the rest of its line."""
    if s[0] in "[{'\"":
        value, end = flow(s, 0) if s[0] in "[{" else quoted(s, 0)
        if s[end:].strip():
            raise Unsupported("more after a value: " + s)
        return value
    if s[0] in "&*!|>%@`" or re.search(r":( |$)", s):
        raise Unsupported("a value this does not read: " + s)
    return plain(s)


def is_item(content):
    return content == "-" or content.startswith("- ")


def key_of(content):
    """(key, the rest of the line) of a mapping line, or None."""
    if content.startswith("? "):
        raise Unsupported("a complex key")
    if content[0] in "[{":
        return None
    if content[0] in "'\"":
        key, end = quoted(content, 0)
        rest = content[end:]
        if rest == ":" or rest.startswith(": "):
            return key, rest[1:].strip()
        return None
    m = re.search(r":( |$)", content)
    if m is None:
        return None
    return content[: m.start()].rstrip(), content[m.end() :].strip()


class Reader:
    """Block YAML with flow collections and quoted scalars on one line; the
    line span of each item of each block sequence, by the list's id."""

    def __init__(self, text):
        self.lines, self.spans = [], {}
        for number, raw in enumerate(text.split("\n")):
            body = uncomment(raw)
            content = body.lstrip(" ")
            if not content:
                continue
            if content.startswith("\t"):
                raise Unsupported("a tab in the indentation")
            if content == "---" and not self.lines:
                continue
            if content in ("---", "...") or content.startswith("%"):
                raise Unsupported("more than one document")
            self.lines.append([number, len(body) - len(content), content])

    def read(self):
        if not self.lines:
            return None
        value, i = self.node(0, self.lines[0][1])
        if i != len(self.lines):
            raise Unsupported("line %d" % (self.lines[i][0] + 1))
        return value

    def node(self, i, indent):
        content = self.lines[i][2]
        if is_item(content):
            return self.sequence(i, indent)
        if key_of(content) is not None:
            return self.mapping(i, indent)
        return inline(content), i + 1

    def child(self, i, indent, sequence_here):
        """The node under the line before i, or None."""
        if i < len(self.lines):
            deeper = self.lines[i][1] > indent
            if deeper or (sequence_here and self.lines[i][1] == indent and is_item(self.lines[i][2])):
                return self.node(i, self.lines[i][1])
        return None, i

    def sequence(self, i, indent):
        items, spans = [], []
        while i < len(self.lines) and self.lines[i][1] == indent and is_item(self.lines[i][2]):
            number, _, content = self.lines[i]
            rest = content[1:].lstrip(" ")
            if rest:
                self.lines[i] = [number, indent + len(content) - len(rest), rest]
                value, j = self.node(i, self.lines[i][1])
            else:
                value, j = self.child(i + 1, indent, False)
            items.append(value)
            spans.append((number, self.lines[j - 1][0]))
            i = j
        self.spans[id(items)] = spans
        return items, i

    def mapping(self, i, indent):
        result = {}
        while i < len(self.lines) and self.lines[i][1] == indent:
            split = key_of(self.lines[i][2])
            if split is None:
                raise Unsupported("line %d" % (self.lines[i][0] + 1))
            key, rest = split
            if key in result:
                raise Unsupported("the key %s twice" % key)
            if rest:
                result[key], i = inline(rest), i + 1
            else:
                result[key], i = self.child(i + 1, indent, True)
        return result, i


def reads_as(text, expected):
    try:
        return Reader(text).read() == expected
    except Unsupported:
        return False


def scalar(v):
    if v is None:
        return "null"
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, (int, float)):
        return repr(v)
    if re.fullmatch(r"[A-Za-z0-9_./][A-Za-z0-9_./-]*", v) and plain(v) == v:
        return v
    return json.dumps(v)


def dump(value, indent=0):
    """Block YAML lines for value."""
    pad = " " * indent
    if isinstance(value, dict) and value:
        out = []
        for key, v in value.items():
            if isinstance(v, (dict, list)) and v:
                out.append(pad + scalar(key) + ":")
                out.extend(dump(v, indent if isinstance(v, list) else indent + 2))
            else:
                out.append(pad + scalar(key) + ": " + dump(v)[0])
        return out
    if isinstance(value, list) and value:
        out = []
        for v in value:
            inner = dump(v, indent + 2)
            out.append(pad + "- " + inner[0][indent + 2 :])
            out.extend(inner[1:])
        return out
    if value == {}:
        return [pad + "{}"]
    if value == []:
        return [pad + "[]"]
    return [pad + scalar(value)]


def router_patch(document, spiffe):
    args = document["spec"]["template"]["spec"]["containers"][0].get("args", [])
    new, changed = [], False
    for arg in args:
        if arg.startswith(FLAG + "="):
            values = arg[len(FLAG) + 1 :].split(",")
            kept = [v for v in values if v.strip() != spiffe]
            if len(kept) != len(values):
                changed = True
                if not any(v.strip() for v in kept):
                    continue
                arg = FLAG + "=" + ",".join(kept)
        new.append(arg)
    if changed:
        return [{"op": "test", "path": ARGS, "value": args}, {"op": "replace", "path": ARGS, "value": new}]
    if any(spiffe in re.split(r"[=,\s]+", arg) for arg in args):
        sys.exit(3)
    return None


def policy_patch(document, atespace):
    text = (document.get("data") or {}).get("namespace-policy.yaml")
    if text is None:
        return None
    reader = Reader(text)
    root = reader.read()
    policies = root.get("policies") if isinstance(root, dict) else None
    if root is not None and not isinstance(root, dict) or not isinstance(policies, (list, type(None))):
        raise Unsupported("the policy is not a mapping with a list of policies")
    ours = [n for n, entry in enumerate(policies or []) if isinstance(entry, dict) and entry.get("atespace") == atespace]
    if not ours:
        if re.search(r"(?<![A-Za-z0-9_.-])" + re.escape(atespace) + r"(?![A-Za-z0-9_.-])", text):
            sys.exit(3)
        return None
    expected = dict(root, policies=[e for n, e in enumerate(policies) if n not in ours])
    new = None
    spans = reader.spans.get(id(policies))
    if spans:
        gone = {line for n in ours for line in range(spans[n][0], spans[n][1] + 1)}
        candidate = "\n".join(line for n, line in enumerate(text.split("\n")) if n not in gone)
        if not expected["policies"]:
            candidate = re.sub(r"(?m)^policies:[ \t]*$", "policies: []", candidate, count=1)
        if reads_as(candidate, expected):
            new = candidate
    if new is None:
        new = "\n".join(dump(expected)) + ("\n" if text.endswith("\n") else "")
        if not reads_as(new, expected):
            raise Unsupported("the policy could not be written back")
    return [{"op": "test", "path": POLICY, "value": text}, {"op": "replace", "path": POLICY, "value": new}]


def refuse(why):
    print("%s" % why, file=sys.stderr)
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
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o600)
    except OSError as e:
        refuse("%s could not be opened: %s" % (path, e.strerror))
    own_file(os.fstat(fd), path)


def lock_held(path):
    st = os.fstat(9)
    own_file(st, path)
    now = os.lstat(path)
    if (now.st_dev, now.st_ino) != (st.st_dev, st.st_ino):
        refuse("%s changed while it was opened" % path)


command, argument = sys.argv[1], sys.argv[2]
try:
    if command == "lock":
        lock(argument)
    elif command == "lock-held":
        lock_held(argument)
    else:
        edit = router_patch if command == "router-patch" else policy_patch
        patch = edit(json.load(sys.stdin), argument)
        if patch is not None:
            print(json.dumps(patch))
except (Unsupported, ValueError, KeyError, IndexError, TypeError, AttributeError, OSError) as e:
    print("cleanup: %s" % (e,), file=sys.stderr)
    sys.exit(1)
PY
)"
grants() { python3 -c "${GRANTS_PY}" "$@"; }

# The two shared objects: read_<what>, patch_<what> PATCH, and what is said.
read_router() { k -n ate-system get deployment atenet-router -o json; }
patch_router() { k -n ate-system patch deployment atenet-router --type json --patch "$1" >/dev/null; }
read_policy() { k -n ate-system get configmap k8s-credential-provider-namespace-policy -o json; }
patch_policy() { k -n ate-system patch configmap k8s-credential-provider-namespace-policy --type json --patch "$1" >/dev/null; }

# Whether a run changed $1 (router or policy) and has not yet seen the
# component run with the change.
pending() { [[ -e "${PENDING}.${1}-pending" ]]; }
unmark() { rm -f "${PENDING}.${1}-pending"; }

# Take every grant of the deck's out of $1 (router or policy), which names it
# as $2: done when a read finds none left, a failure said otherwise.
remove_grants() {
  local what="$1" grant="$2" describe still attempt current patch rc
  case "${what}" in
    router)
      describe="the router's Deployment"
      still="the router's arguments still name ${grant}"
      ;;
    policy)
      describe="the credential provider's namespace policy"
      still="the credential provider's policy still names atespace ${grant}"
      ;;
  esac
  for attempt in 1 2 3 4 5 6; do
    current="$("read_${what}")" || { fail "${describe} could not be read"; return 1; }
    patch="$(grants "${what}-patch" "${grant}" <<<"${current}")"
    rc=$?
    case "${rc}" in
      0) ;;
      3)
        fail "${still}, in a form this script does not take out"
        return 1
        ;;
      *)
        fail "${describe} could not be parsed"
        return 1
        ;;
    esac
    [[ -z "${patch}" ]] && return 0
    ((attempt == 6)) && break
    : >"${PENDING}.${what}-pending" || { fail "${PENDING}.${what}-pending could not be written"; return 1; }
    "patch_${what}" "${patch}" ||
      echo "cleanup: ${describe} changed while it was edited (attempt ${attempt}); reading it again" >&2
  done
  fail "${still}: it changed under each of 5 attempts"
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

# The lock on descriptor 9, in a directory private to this user.
take_lock() {
  local why
  why="$(grants lock "${LOCK}" 2>&1)" || { fail "the grant lock ${LOCK} was not taken: ${why}"; return 1; }
  exec 9>>"${LOCK}" || { fail "the grant lock ${LOCK} was not taken: it could not be opened"; return 1; }
  if ! why="$(grants lock-held "${LOCK}" 2>&1)"; then
    exec 9>&-
    fail "the grant lock ${LOCK} was not taken: ${why}"
    return 1
  fi
  if ! flock -w 900 9; then
    exec 9>&-
    fail "another KinD run held ${LOCK} for 15 minutes"
    return 1
  fi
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
    remove_grants router "${SPIFFE}"
    finish_router
    remove_grants policy "${ATESPACE}"
    finish_provider
    flock -u 9
    exec 9>&-
  else
    fail "so the router's allow-list and the credential provider's policy were not cleaned"
  fi

  # The roles the owner's step 5 and the certificate test made there.
  k -n ate-system delete role,rolebinding "${ATESPACE}-policy-read" "${ATESPACE}-cert-grant" --ignore-not-found >/dev/null ||
    fail "the deck's roles in ate-system could not be deleted"
fi
k delete namespace "${NS}" --ignore-not-found --wait=true --timeout=300s >/dev/null ||
  fail "namespace ${NS} could not be deleted"
exit "${status}"

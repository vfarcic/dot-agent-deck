#!/usr/bin/env python3
# Stand-ins for kubectl, kubectl-ate and helm, for the test of the KinD install
# cleanup script (tests/support/cluster_install_cleanup.sh): it runs against
# these instead of a cluster. One program, named by the link it is run through;
# what the "cluster" holds is the JSON file $FAKE_STATE, which it reads and
# writes on each call:
#
#   release, atespace, roles, namespace: whether each exists
#   actors, templates: their names
#   router_args: the router container's arguments
#   policy: the credential provider's namespace-policy.yaml
#   fail_reads: every get or list fails, as an API that cannot be reached
#   policy_races: how many policy reads are followed, before the patch, by
#       another writer adding an entry of its own
#   fail_restarts: how many provider restarts fail before changing anything
#   fail_router_status: how many router rollout waits fail
#   provider_loaded: the policy the running provider read when it started
#   router_confirmed: whether a rollout wait has succeeded since the router's
#       arguments last changed
import json
import os
import sys

state_path = os.environ["FAKE_STATE"]
with open(state_path) as f:
    state = json.load(f)
name = os.path.basename(sys.argv[0])


def save():
    with open(state_path, "w") as f:
        json.dump(state, f)


def words():
    """The arguments without global options and their values."""
    out, skip = [], False
    for arg in sys.argv[1:]:
        if skip:
            skip = False
        elif arg in ("--kubeconfig", "--context", "--kube-context", "--namespace", "-n", "-a", "-o", "--type", "--patch", "--filter", "--timeout"):
            skip = True
        elif arg.startswith("--"):
            continue
        else:
            out.append(arg)
    return out


def option(flag):
    args = sys.argv[1:]
    return args[args.index(flag) + 1] if flag in args else None


def unreachable():
    print("fake: the API server could not be reached", file=sys.stderr)
    sys.exit(1)


def apply_patch(document, patch):
    """A JSON patch of test, remove and replace ops; False when a test fails."""
    for op in patch:
        keys = op["path"].strip("/").split("/")
        parent = document
        for key in keys[:-1]:
            parent = parent[int(key)] if isinstance(parent, list) else parent[key]
        last = int(keys[-1]) if isinstance(parent, list) else keys[-1]
        if op["op"] == "test":
            if parent[last] != op["value"]:
                return False
        elif op["op"] == "remove":
            del parent[last]
        elif op["op"] == "replace":
            parent[last] = op["value"]
    return True


w = words()
if name == "helm":
    if w[0] == "list":
        if state["fail_reads"]:
            unreachable()
        if state["release"]:
            print("deck")
    elif w[0] == "uninstall":
        state["release"] = False
elif name == "kubectl-ate":
    verb, kind = w[0], w[1]
    if verb == "get":
        if state["fail_reads"]:
            unreachable()
        if kind == "atespace":
            if not state["atespace"]:
                print("Error: rpc error: code = NotFound desc = Atespace not found", file=sys.stderr)
                sys.exit(1)
        elif kind == "actors":
            print(json.dumps({"actors": [{"metadata": {"name": n}} for n in state["actors"]]} if state["actors"] else {}))
        elif kind == "actor-templates":
            print(json.dumps({"actorTemplates": [{"metadata": {"name": n}} for n in state["templates"]]} if state["templates"] else {}))
    elif verb == "delete":
        if kind == "actor":
            state["actors"] = [n for n in state["actors"] if n != w[2]]
        elif kind == "actor-template":
            state["templates"] = [n for n in state["templates"] if n != w[2]]
        elif kind == "atespace":
            if state["templates"] or state["actors"]:
                print("Error: the atespace still holds actors or templates", file=sys.stderr)
                sys.exit(1)
            state["atespace"] = False
elif name == "kubectl":
    verb = w[0]
    if verb == "get":
        if state["fail_reads"]:
            unreachable()
        if w[1] == "deployment":
            print(json.dumps({"spec": {"template": {"spec": {"containers": [{"args": state["router_args"]}]}}}}))
        elif w[1] == "configmap":
            print(json.dumps({"data": {"namespace-policy.yaml": state["policy"]}}))
            if state["policy_races"] > 0:
                state["policy_races"] -= 1
                state["policy"] += "\n- atespace: raced-%d\n  allowedNamespaces:\n  - elsewhere" % state["policy_races"]
    elif verb == "patch":
        patch = json.loads(option("--patch"))
        if w[1] == "deployment":
            document = {"spec": {"template": {"spec": {"containers": [{"args": list(state["router_args"])}]}}}}
            if not apply_patch(document, patch):
                print("fake: the test operation failed", file=sys.stderr)
                sys.exit(1)
            state["router_args"] = document["spec"]["template"]["spec"]["containers"][0]["args"]
            state["router_confirmed"] = False
        elif w[1] == "configmap":
            document = {"data": {"namespace-policy.yaml": state["policy"]}}
            if not apply_patch(document, patch):
                print("fake: the test operation failed", file=sys.stderr)
                sys.exit(1)
            state["policy"] = document["data"]["namespace-policy.yaml"]
    elif verb == "delete":
        if w[1] == "namespace":
            state["namespace"] = False
        elif w[1] == "role,rolebinding":
            state["roles"] = False
    elif verb == "rollout":
        if w[1] == "restart" and w[2] == "deployment/k8s-credential-provider":
            if state.get("fail_restarts", 0) > 0:
                state["fail_restarts"] -= 1
                save()
                print("fake: the restart failed", file=sys.stderr)
                sys.exit(1)
            state["provider_loaded"] = state["policy"]
        elif w[1] == "status" and w[2] == "deployment/atenet-router":
            if state.get("fail_router_status", 0) > 0:
                state["fail_router_status"] -= 1
                save()
                print("fake: the rollout did not finish in time", file=sys.stderr)
                sys.exit(1)
            state["router_confirmed"] = True
save()

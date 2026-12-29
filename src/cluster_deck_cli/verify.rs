//! PRD #2662 M9c: `cluster-deck verify`, whether an installed deck is what
//! the chart renders, read from its live objects through the user's
//! `kubectl`. It writes nothing.
//!
//! It fails on a second container, on another security context or other
//! mounts, on a Service or Ingress that selects the pod, on a link Secret
//! that Helm or a GitOps tool owns, on a pod that does not run, with why, and
//! on a listed credential whose Secret or key is not there.
//! The StatefulSet and its pod are both read: an admission webhook changes
//! only the pod, and a changed workload may not have reached its pod yet.
//!
//! How the deck was installed makes no difference: the StatefulSet a GitOps
//! tool applied carries that tool's marks, and those are not looked at. Only
//! the link's Secrets must carry none, since a tool that owns them has their
//! keys in a file, a release or a repository. Their data is never asked for,
//! nor the value of a label or annotation, where a tool may keep a copy.
//!
//! Each line is one function over the objects [`run`] read, so a new check is
//! one more line.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::discover::decks;
use super::{
    Kubectl, KubectlError, Line, Report, Target, client_secret_name, credentials, outside_name,
    outside_names, outside_text, server_secret_name, shell_quote, workload_name,
};
use crate::substrate::check::PieceState;

/// The one container of the deck's pod.
const CONTAINER: &str = "deck";

/// Labels and annotations by which Helm, `kubectl apply` and the GitOps tools
/// mark what they own: a whole key, or a prefix ending in `/`.
const OWNERSHIP_MARKS: [&str; 10] = [
    "app.kubernetes.io/managed-by",
    "app.kubernetes.io/instance",
    "helm.sh/",
    "meta.helm.sh/",
    "argocd.argoproj.io/",
    "kustomize.toolkit.fluxcd.io/",
    "helm.toolkit.fluxcd.io/",
    "kubectl.kubernetes.io/last-applied-configuration",
    "config.k8s.io/owning-inventory",
    "objectset.rio.cattle.io/",
];

/// Run `verify`. An error is an option that was refused before anything ran.
pub fn run(target: &Target) -> Result<Report, String> {
    let target = target.clone().validated()?;
    Ok(checked(&target.kubectl(), &target, None))
}

/// [`run`] for deck `id` of this computer's list, through `kubectl`. Its
/// `target` was accepted when it was registered
/// ([`crate::cluster_link::registry::ClusterDeckEntry::validate`]), which
/// keeps a value that only holds what looks like a credential: it is not
/// refused here as a typed one is, and is shown hidden.
pub(crate) fn run_registered(kubectl: &Kubectl, target: &Target, id: &str) -> Report {
    checked(kubectl, target, Some(id))
}

/// The lines for the deck of `target`: the one with `id`, or with its name.
fn checked(kubectl: &Kubectl, target: &Target, id: Option<&str>) -> Report {
    Report {
        lines: match installed(kubectl, target, id) {
            Ok((id, running)) => lines(kubectl, target, &id, running),
            Err(line) => vec![line],
        },
    }
}

/// The id of the one deck with `id`, or of this name, that is installed, and
/// its line.
fn installed(kubectl: &Kubectl, target: &Target, id: Option<&str>) -> Result<(String, Line), Line> {
    let title = "Deck";
    let shown = target.shown();
    let (name, namespace) = (&shown.name, &shown.namespace);
    let fail = |message: String| Line::new(PieceState::Fail, title, message);
    let mut ids: Vec<String> = decks(kubectl, Some(&target.namespace))
        .map_err(|e| {
            fail(format!(
                "the decks in namespace {namespace} of context {} could not be read: {e}",
                shown.context
            ))
        })?
        .into_iter()
        .filter(|deck| match id {
            Some(id) => deck.id == id,
            None => deck.name == target.name,
        })
        .map(|deck| deck.id)
        .collect();
    match (ids.pop(), ids.is_empty()) {
        (Some(id), true) if super::is_deck_id(&id) => {
            let line = Line::new(
                PieceState::Pass,
                title,
                format!("{name} (id {id}) is installed in namespace {namespace}"),
            );
            Ok((id, line))
        }
        (Some(id), true) => Err(fail(format!(
            "the StatefulSet of {name} carries the id {}, which is not a deck id",
            outside_name(&id)
        ))),
        (Some(_), false) => Err(fail(format!(
            "namespace {namespace} holds more than one deck named {name}"
        ))
        .remedy("Uninstall the ones you do not want, then run verify again")),
        (None, _) => Err(fail(format!(
            "no deck named {name} is installed in namespace {namespace} of context {}",
            shown.context
        ))
        .remedy(
            "Run the helm command prepare printed, or let your GitOps tool apply the chart, then run verify again",
        )),
    }
}

fn lines(kubectl: &Kubectl, target: &Target, id: &str, installed: Line) -> Vec<Line> {
    let namespace = format!("--namespace={}", target.namespace);
    let workload = workload_name(id);
    let get = |kind: &str, name: &str| {
        kubectl.json(&[
            "get",
            kind,
            name,
            &namespace,
            "--ignore-not-found",
            "--output=json",
        ])
    };
    let (set, pod) = match (
        get("statefulset", &workload),
        get("pod", &format!("{workload}-0")),
    ) {
        (Ok(set), Ok(pod)) => (set, pod),
        (Err(e), _) | (_, Err(e)) => {
            return vec![
                installed,
                Line::new(
                    PieceState::Fail,
                    "Pod",
                    format!("the deck's StatefulSet and pod could not be read: {e}"),
                ),
            ];
        }
    };
    let template = &set["spec"]["template"];
    let claims: Vec<&str> = set["spec"]["volumeClaimTemplates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|claim| claim["metadata"]["name"].as_str())
        .collect();
    let mut specs = vec![Spec {
        of: "the StatefulSet",
        spec: &template["spec"],
        claim: None,
    }];
    if !pod.is_null() {
        specs.push(Spec {
            of: "the pod",
            spec: &pod["spec"],
            claim: Some(format!("state-{workload}-0")),
        });
    }
    // What both have is said once.
    let each = |found: &dyn Fn(&Spec) -> Vec<String>| -> Vec<String> {
        let mut whose: Vec<(String, Vec<&str>)> = Vec::new();
        for spec in &specs {
            for what in found(spec) {
                match whose.iter_mut().find(|(said, _)| *said == what) {
                    Some((_, of)) => of.push(spec.of),
                    None => whose.push((what, vec![spec.of])),
                }
            }
        }
        whose
            .into_iter()
            .map(|(what, of)| match of.as_slice() {
                [one] => format!("{one} {what}"),
                _ => format!("the pod, like its StatefulSet, {what}"),
            })
            .collect()
    };
    let mut mounts = each(&|spec| mounts(spec, id));
    if claims != ["state"] {
        mounts.push("the StatefulSet has volume claims other than the deck's own".into());
    }
    let labels = [&template["metadata"]["labels"], &pod["metadata"]["labels"]];
    let mut lines = vec![
        installed,
        pod_line(&pod, &workload),
        deviations(
            "Containers",
            each(&containers),
            "the pod runs the deck's container and no other",
        ),
        deviations(
            "Security context",
            each(&|spec| security(spec, &workload)),
            "the pod and its container have the chart's",
        ),
        deviations("Mounts", mounts, "the pod mounts what the chart mounts"),
        network_line(kubectl, &namespace, &labels),
        link_keys_line(kubectl, target, id),
    ];
    lines.extend(credentials::installed_lines(kubectl, target, id));
    lines
}

/// One pod spec, the StatefulSet's or the live pod's.
struct Spec<'a> {
    of: &'static str,
    spec: &'a Value,
    /// The claim of the pod's own volume. The StatefulSet's template does not
    /// name it.
    claim: Option<String>,
}

impl Spec<'_> {
    fn items(&self, key: &str) -> impl Iterator<Item = &Value> {
        self.spec[key].as_array().into_iter().flatten()
    }

    fn container(&self) -> &Value {
        self.items("containers")
            .find(|c| c["name"] == CONTAINER)
            .unwrap_or(&Value::Null)
    }
}

/// A name in an object, as [`outside_name`] shows it.
fn shown(value: &Value) -> String {
    value.as_str().map_or("without a name".into(), outside_name)
}

/// A word the cluster chose to say why, such as a reason or a phase: a
/// diagnostic, so framed as [`outside_text`] frames it.
fn said(value: &Value) -> String {
    value.as_str().map_or("unknown".into(), outside_text)
}

/// A line that fails on each of `found`, or passes with `holds`.
fn deviations(title: &'static str, found: Vec<String>, holds: &str) -> Line {
    if found.is_empty() {
        return Line::new(PieceState::Pass, title, holds);
    }
    Line::new(PieceState::Fail, title, found.join("; ")).remedy(
        "Install the published chart again without changes, and look for what changes the pod in this namespace",
    )
}

/// What [`Line`] the pod's state makes, with the last thing a stopped deck
/// said.
fn pod_line(pod: &Value, workload: &str) -> Line {
    let title = "Pod";
    if pod.is_null() {
        return Line::new(
            PieceState::Fail,
            title,
            format!("{workload}-0 does not exist"),
        );
    }
    let status = pod["status"]["containerStatuses"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|status| status["name"] == CONTAINER)
        .unwrap_or(&Value::Null);
    let ended = [
        &status["state"]["terminated"],
        &status["lastState"]["terminated"],
    ]
    .into_iter()
    .find(|ended| !ended.is_null())
    .map(|ended| {
        let code = ended["exitCode"].as_i64().unwrap_or(-1);
        match ended["message"].as_str().map(str::trim) {
            Some(said) if !said.is_empty() => {
                format!("it last ended with code {code}: {}", last_words(said))
            }
            _ => format!(
                "it last ended with code {code} ({})",
                said(&ended["reason"])
            ),
        }
    });
    let restarts = status["restartCount"].as_u64().unwrap_or(0);
    if status["ready"] == true {
        let mut message = format!("{workload}-0 is running");
        if let (1.., Some(ended)) = (restarts, &ended) {
            message.push_str(&format!(", restarted {restarts} times; {ended}"));
        }
        return Line::new(PieceState::Pass, title, message);
    }
    let waiting = &status["state"]["waiting"];
    let unscheduled = pod["status"]["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["type"] == "PodScheduled" && c["status"] == "False");
    let mut why = Vec::new();
    if let Some(reason) = waiting["reason"].as_str() {
        why.push(outside_text(reason));
    }
    if let Some(said) = waiting["message"].as_str() {
        why.push(last_words(said));
    }
    if let Some(said) = unscheduled.and_then(|c| c["message"].as_str()) {
        why.push(last_words(said));
    }
    why.extend(ended);
    if why.is_empty() {
        why.push(format!("its phase is {}", said(&pod["status"]["phase"])));
    }
    Line::new(
        PieceState::Fail,
        title,
        format!("{workload}-0 is not running: {}", why.join("; ")),
    )
}

/// The end of what a stopped container left, where its error is, as
/// [`outside_text`] shows it. The whole of it is searched for a token, since a
/// cut can fall inside one.
///
/// The deck's log is on the same stream, and what it stopped for is printed
/// after the last line of it, so that alone is shown when it is there.
fn last_words(said: &str) -> String {
    const LIMIT: usize = 400;
    let logged = |line: &str| {
        let mut words = line.split_whitespace();
        let time = words.next().unwrap_or_default();
        chrono::DateTime::parse_from_rfc3339(time).is_ok()
            && matches!(
                words.next(),
                Some("ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE")
            )
    };
    let after = match said.lines().rfind(|line| logged(line)) {
        Some(line) => said.rsplit(line).next().unwrap_or_default().trim(),
        None => "",
    };
    let said = if after.is_empty() { said.trim() } else { after };
    let cut = said.chars().count().saturating_sub(LIMIT);
    if cut == 0 || crate::deck_list::hides(said) {
        return outside_text(said);
    }
    let tail: String = said.chars().skip(cut).collect();
    outside_text(&format!("…{tail}"))
}

/// Containers other than the deck's.
fn containers(spec: &Spec) -> Vec<String> {
    let mut found: Vec<String> = ["containers", "initContainers", "ephemeralContainers"]
        .into_iter()
        .flat_map(|key| spec.items(key).map(move |c| (key, c)))
        .filter(|(key, c)| *key != "containers" || c["name"] != CONTAINER)
        .map(|(_, c)| format!("has a second container, {}", shown(&c["name"])))
        .collect();
    if spec.container().is_null() {
        found.push(format!("has no container {CONTAINER}"));
    }
    found
}

/// The keys whose values in `live` are not those in `expected`.
fn differing(expected: &Value, live: &Value) -> Vec<String> {
    let keys = |value: &Value| -> BTreeSet<String> {
        value
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| !v.is_null())
            .map(|(key, _)| key.clone())
            .collect()
    };
    keys(expected)
        .union(&keys(live))
        .filter(|key| expected[key.as_str()] != live[key.as_str()])
        // What the API server writes in by itself.
        .filter(|key| !(key.as_str() == "procMount" && live[key.as_str()] == "Default"))
        .map(|key| outside_name(key))
        .collect()
}

/// The chart's security contexts, the pod's and its container's.
fn chart_security() -> (Value, Value) {
    let pod = json!({
        "runAsNonRoot": true,
        "runAsUser": 65532,
        "runAsGroup": 65532,
        "fsGroup": 65532,
        "seccompProfile": {"type": "RuntimeDefault"},
    });
    let container = json!({
        "allowPrivilegeEscalation": false,
        "privileged": false,
        "readOnlyRootFilesystem": true,
        "capabilities": {"drop": ["ALL"]},
    });
    (pod, container)
}

/// What of the pod's and its container's isolation is not the chart's.
fn security(spec: &Spec, workload: &str) -> Vec<String> {
    let mut found = Vec::new();
    let (pod, container) = chart_security();
    for (whose, expected, live) in [
        ("pod", &pod, &spec.spec["securityContext"]),
        (
            "container",
            &container,
            &spec.container()["securityContext"],
        ),
    ] {
        let keys = differing(expected, live);
        if !keys.is_empty() {
            found.push(format!(
                "has another {whose} security context ({})",
                keys.join(", ")
            ));
        }
    }
    for shared in ["hostNetwork", "hostPID", "hostIPC", "shareProcessNamespace"] {
        if spec.spec[shared] == true {
            found.push(format!("sets {shared}"));
        }
    }
    if spec.spec["automountServiceAccountToken"] != false {
        found.push("mounts its account's Kubernetes token".into());
    }
    if spec.spec["serviceAccountName"] != workload {
        found.push("runs as another ServiceAccount".into());
    }
    let opened = spec.container()["ports"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|port| port["hostPort"].as_u64().unwrap_or(0) > 0);
    if opened {
        found.push("opens a port on its node".into());
    }
    found
}

/// The pod's volumes, with every field the chart sets on them
/// (`charts/dot-agent-deck/templates/statefulset.yaml`; `install_026` checks
/// this against the rendered chart). `claim` is `None` for the StatefulSet,
/// whose template does not name its own volume.
fn chart_volumes(id: &str, claim: Option<&str>) -> BTreeMap<String, Value> {
    let install = format!("{}-install", workload_name(id));
    let mut volumes = BTreeMap::from([
        (
            "cluster".to_string(),
            json!({"projected": {"defaultMode": 0o440, "sources": [
                {"configMap": {
                    "name": install,
                    "items": [{"key": "install.toml", "path": "install.toml"}],
                }},
                {"clusterTrustBundle": {
                    "signerName": "servicedns.podcert.ate.dev/identity",
                    "labelSelector": {"matchLabels": {"podcert.ate.dev/canarying": "live"}},
                    "path": "substrate-ca.crt",
                }},
                {"serviceAccountToken": {
                    "audience": "api.ate-system.svc",
                    "expirationSeconds": 3600,
                    "path": "control-api-token",
                }},
                {"podCertificate": {
                    "signerName": "podidentity.podcert.ate.dev/identity",
                    "keyType": "ECDSAP256",
                    "credentialBundlePath": "router-identity.pem",
                }},
                {"serviceAccountToken": {"expirationSeconds": 3600, "path": "kubernetes-token"}},
                {"configMap": {
                    "name": "kube-root-ca.crt",
                    "items": [{"key": "ca.crt", "path": "kubernetes-ca.crt"}],
                }},
            ]}}),
        ),
        (
            "link".to_string(),
            json!({"secret": {"secretName": server_secret_name(id), "defaultMode": 0o440}}),
        ),
        (
            "tmp".to_string(),
            json!({"emptyDir": {"sizeLimit": "64Mi"}}),
        ),
    ]);
    if let Some(claim) = claim {
        volumes.insert(
            "state".to_string(),
            json!({"persistentVolumeClaim": {"claimName": claim}}),
        );
    }
    volumes
}

/// The mounts the chart gives the deck's container.
fn chart_mounts() -> Vec<Value> {
    vec![
        json!({"name": "cluster", "mountPath": "/run/dot-agent-deck/cluster", "readOnly": true}),
        json!({"name": "link", "mountPath": "/run/dot-agent-deck/link", "readOnly": true}),
        json!({"name": "state", "mountPath": "/var/lib/dot-agent-deck"}),
        json!({"name": "tmp", "mountPath": "/tmp"}),
    ]
}

/// The pod spec the chart gives deck `id`, for a test's stand-in cluster:
/// the StatefulSet's, or with `claim` the live pod's.
#[cfg(all(test, unix))]
pub(crate) fn chart_spec(id: &str, claim: Option<&str>) -> Value {
    let (pod, container) = chart_security();
    let volumes: Vec<Value> = chart_volumes(id, claim)
        .into_iter()
        .map(|(name, mut volume)| {
            volume["name"] = name.into();
            volume
        })
        .collect();
    json!({
        "securityContext": pod,
        "automountServiceAccountToken": false,
        "serviceAccountName": workload_name(id),
        "containers": [{
            "name": CONTAINER,
            "securityContext": container,
            "volumeMounts": chart_mounts(),
        }],
        "volumes": volumes,
    })
}

/// What the API server writes into a volume or mount that does not set it.
const SERVER_DEFAULTS: [(&str, u64); 1] = [("maxExpirationSeconds", 86400)];

/// The fields of `live` that are not as in `expected`, each by its path below
/// `at`. A field that is absent, empty or false is as good as another such
/// one.
fn other_fields(at: &str, expected: &Value, live: &Value, found: &mut BTreeSet<String>) {
    let unset = |value: &Value| matches!(value, Value::Null | Value::Bool(false)) || *value == "";
    match (expected, live) {
        (Value::Object(expected), Value::Object(live)) => {
            let keys: BTreeSet<&String> = expected.keys().chain(live.keys()).collect();
            for key in keys {
                let [expected, live] =
                    [expected, live].map(|map| map.get(key).unwrap_or(&Value::Null));
                let filled_in = expected.is_null()
                    && SERVER_DEFAULTS
                        .iter()
                        .any(|(name, value)| key == name && *live == *value);
                if !filled_in {
                    let at = if at.is_empty() {
                        outside_name(key)
                    } else {
                        format!("{at}.{}", outside_name(key))
                    };
                    other_fields(&at, expected, live, found);
                }
            }
        }
        (Value::Array(expected), Value::Array(live)) if expected.len() == live.len() => {
            for (expected, live) in expected.iter().zip(live) {
                other_fields(at, expected, live, found);
            }
        }
        _ if expected == live || (unset(expected) && unset(live)) => {}
        _ => {
            found.insert(at.to_string());
        }
    }
}

/// `volume` with the sources it puts together in one order: theirs does not
/// change what is in it.
fn in_order(mut volume: Value) -> Value {
    if let Some(sources) = volume["projected"]["sources"].as_array_mut() {
        sources.sort_by_cached_key(|source| {
            let (kind, source) = source
                .as_object()
                .and_then(|source| source.iter().next())
                .map_or(("", &Value::Null), |(kind, source)| (kind.as_str(), source));
            let which = ["signerName", "audience", "name"]
                .map(|key| source[key].as_str().unwrap_or_default().to_string());
            (kind.to_string(), which)
        });
    }
    volume
}

/// The volumes and mounts of `spec` that are not the chart's.
fn mounts(spec: &Spec, id: &str) -> Vec<String> {
    let others = |expected: &Value, live: &Value| -> Option<String> {
        let mut fields = BTreeSet::new();
        other_fields("", expected, live, &mut fields);
        (!fields.is_empty()).then(|| Vec::from_iter(fields).join(", "))
    };
    let mut volumes = chart_volumes(id, spec.claim.as_deref());
    let mut found = Vec::new();
    for volume in spec.items("volumes") {
        let name = volume["name"].as_str().unwrap_or_default();
        let Some(mut expected) = volumes.remove(name) else {
            found.push(format!(
                "has a volume that is not the chart's, {}",
                shown(&volume["name"])
            ));
            continue;
        };
        expected["name"] = name.into();
        if let Some(fields) = others(&in_order(expected), &in_order(volume.clone())) {
            found.push(format!(
                "has another volume {name} than the chart's ({fields})"
            ));
        }
    }
    found.extend(volumes.keys().map(|name| format!("has no volume {name}")));

    let mut expected = chart_mounts();
    for mount in spec.container()["volumeMounts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let place = expected
            .iter()
            .position(|e| e["name"] == mount["name"] && e["mountPath"] == mount["mountPath"]);
        let what = format!(
            "mounts {} at {}",
            shown(&mount["name"]),
            shown(&mount["mountPath"])
        );
        match place.map(|i| expected.remove(i)) {
            None => found.push(format!("{what}, which the chart does not")),
            Some(expected) => {
                if let Some(fields) = others(&expected, mount) {
                    found.push(format!("{what} otherwise than the chart does ({fields})"));
                }
            }
        }
    }
    found.extend(expected.iter().map(|mount| {
        format!(
            "does not mount {} at {} as the chart does",
            shown(&mount["name"]),
            shown(&mount["mountPath"])
        )
    }));
    if spec.container()["volumeDevices"]
        .as_array()
        .is_some_and(|devices| !devices.is_empty())
    {
        found.push("uses a block device".into());
    }
    found
}

/// A Service's name and the labels it selects pods by.
type Service = (String, BTreeMap<String, String>);

/// Whether a Service selects the pod, and which Ingresses lead to those.
/// Endpoints somebody wrote by hand are not looked at.
fn network_line(kubectl: &Kubectl, namespace: &str, labels: &[&Value]) -> Line {
    let title = "Network";
    // Each Service's name and selector, which kubectl prints as JSON.
    let args = [
        "get",
        "services",
        namespace,
        "--output=jsonpath={range .items[*]}{.metadata.name}{\"\\t\"}{.spec.selector}{\"\\n\"}{end}",
    ]
    .map(String::from);
    let services: Result<Vec<Service>, String> = kubectl
        .run(&args, None)
        .map_err(|e| e.to_string())
        .and_then(|said| {
            said.lines()
                .map(|line| match line.split_once('\t') {
                    Some((name, "")) => Ok((name.to_string(), BTreeMap::new())),
                    Some((name, selector)) => serde_json::from_str(selector)
                        .map(|selector| (name.to_string(), selector))
                        .map_err(|_| "kubectl's list of them is not as expected".to_string()),
                    None => Err("kubectl's list of them is not as expected".to_string()),
                })
                .collect()
        });
    let services = match services {
        Ok(services) => services,
        Err(e) => {
            return Line::new(
                PieceState::Fail,
                title,
                format!("the namespace's Services could not be read: {e}"),
            );
        }
    };
    let selecting: Vec<&str> = services
        .iter()
        .filter(|(_, selector)| {
            !selector.is_empty()
                && labels
                    .iter()
                    .any(|labels| selector.iter().all(|(key, v)| labels[key] == *v))
        })
        .map(|(name, _)| name.as_str())
        .collect();
    if selecting.is_empty() {
        return Line::new(PieceState::Pass, title, "no Service selects the pod");
    }
    let mut message = format!("a Service selects the pod: {}", outside_names(&selecting));
    match kubectl.json(&[
        "get",
        "ingresses.networking.k8s.io",
        namespace,
        "--output=json",
    ]) {
        Ok(ingresses) => {
            let leading: Vec<&str> = ingresses["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|ingress| {
                    backends(&ingress["spec"]).any(|service| selecting.contains(&service))
                })
                .filter_map(|ingress| ingress["metadata"]["name"].as_str())
                .collect();
            if !leading.is_empty() {
                message.push_str(&format!(
                    "; an Ingress leads to it: {}",
                    outside_names(&leading)
                ));
            }
        }
        Err(e) => message.push_str(&format!("; the Ingresses could not be read: {e}")),
    }
    Line::new(PieceState::Fail, title, message).remedy(
        "Delete them: the deck is reached through kubectl port-forward, and the chart renders neither",
    )
}

/// The Services an Ingress sends to.
fn backends(spec: &Value) -> impl Iterator<Item = &str> {
    let paths = spec["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|rule| rule["http"]["paths"].as_array().into_iter().flatten())
        .map(|path| &path["backend"]);
    std::iter::once(&spec["defaultBackend"])
        .chain(paths)
        .filter_map(|backend| backend["service"]["name"].as_str())
}

/// Whether the link's two Secrets are there and no tool owns them. The
/// template prints names and keys only.
fn link_keys_line(kubectl: &Kubectl, target: &Target, id: &str) -> Line {
    const TEMPLATE: &str = concat!(
        "--output=go-template={{range .items}}",
        "{{$name := .metadata.name}}{{$name}} there{{\"\\n\"}}",
        "{{range $key, $value := .metadata.labels}}{{$name}} mark {{$key}}{{\"\\n\"}}{{end}}",
        "{{range $key, $value := .metadata.annotations}}{{$name}} mark {{$key}}{{\"\\n\"}}{{end}}",
        "{{range .metadata.ownerReferences}}{{$name}} owner {{.kind}}{{\"\\n\"}}{{end}}",
        "{{end}}"
    );
    let title = "Link keys";
    let names = [server_secret_name(id), client_secret_name(id)];
    let said = match kubectl.run(
        &[
            "get".into(),
            "secrets".into(),
            names[0].clone(),
            names[1].clone(),
            format!("--namespace={}", target.namespace),
            "--ignore-not-found".into(),
            TEMPLATE.into(),
        ],
        None,
    ) {
        Ok(said) => said,
        Err(KubectlError::Missing) => {
            return Line::new(PieceState::Fail, title, KubectlError::Missing.to_string());
        }
        // About a Secret, so nothing kubectl said is repeated.
        Err(_) => {
            return Line::new(
                PieceState::Fail,
                title,
                "the link's Secrets could not be read",
            )
            .remedy(format!(
                "Check your access with kubectl {} auth can-i get secrets --namespace {}{}",
                target.cluster_flags(),
                shell_quote(&target.shown().namespace),
                super::check::hint(target)
            ));
        }
    };
    let facts: Vec<(&str, &str, &str)> = said
        .lines()
        .filter_map(|line| {
            let mut words = line.trim().splitn(3, ' ');
            Some((words.next()?, words.next()?, words.next().unwrap_or("")))
        })
        .collect();
    let mut found = Vec::new();
    for name in &names {
        let mine = || facts.iter().filter(move |(secret, ..)| secret == name);
        if mine().next().is_none() {
            found.push(format!("{name} does not exist"));
        }
        let marks: BTreeSet<String> = mine()
            .filter_map(|(_, what, which)| match *what {
                "owner" => Some(format!("owned by a {}", outside_name(which))),
                "mark" if is_ownership_mark(which) => Some(outside_name(which)),
                _ => None,
            })
            .collect();
        if !marks.is_empty() {
            found.push(format!(
                "{name} is managed by a tool ({})",
                marks.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    if found.is_empty() {
        return Line::new(
            PieceState::Pass,
            title,
            "the link's two Secrets are there, and no tool owns them",
        );
    }
    Line::new(PieceState::Fail, title, found.join("; ")).remedy(
        "The keys must come from prepare alone, or they are also in a file, a release or a repository. Take them out of the tool, delete both Secrets and run prepare again for new keys",
    )
}

fn is_ownership_mark(key: &str) -> bool {
    OWNERSHIP_MARKS.iter().any(|mark| {
        if mark.ends_with('/') {
            key.starts_with(mark)
        } else {
            key == *mark
        }
    })
}

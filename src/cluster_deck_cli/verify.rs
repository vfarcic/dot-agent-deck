//! PRD #2662 M9c: `cluster-deck verify`, whether an installed deck is what
//! the chart renders, read from its live objects through the user's
//! `kubectl`. It writes nothing.
//!
//! It fails on a second container, on another security context or other
//! mounts, on a Service or Ingress that selects the pod, on a link Secret
//! that Helm or a GitOps tool owns, and on a pod that does not run, with why.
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
    Kubectl, KubectlError, Line, Report, Target, client_secret_name, outside_text,
    server_secret_name, workload_name,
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
    let kubectl = target.kubectl();
    Ok(Report {
        lines: match installed(&kubectl, &target) {
            Ok((id, running)) => lines(&kubectl, &target, &id, running),
            Err(line) => vec![line],
        },
    })
}

/// The id of the one deck of this name that is installed, and its line.
fn installed(kubectl: &Kubectl, target: &Target) -> Result<(String, Line), Line> {
    let title = "Deck";
    let (name, namespace) = (&target.name, &target.namespace);
    let fail = |message: String| Line::new(PieceState::Fail, title, message);
    let mut ids: Vec<String> = decks(kubectl, Some(namespace))
        .map_err(|e| {
            fail(format!(
                "the decks in namespace {namespace} of context {} could not be read: {e}",
                target.context
            ))
        })?
        .into_iter()
        .filter(|deck| &deck.name == name)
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
            outside_text(&id)
        ))),
        (Some(_), false) => Err(fail(format!(
            "namespace {namespace} holds more than one deck named {name}"
        ))
        .remedy("Uninstall the ones you do not want, then run verify again")),
        (None, _) => Err(fail(format!(
            "no deck named {name} is installed in namespace {namespace} of context {}",
            target.context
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
    let labels = if pod.is_null() {
        &template["metadata"]["labels"]
    } else {
        &pod["metadata"]["labels"]
    };
    vec![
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
        network_line(kubectl, &namespace, labels),
        link_keys_line(kubectl, &namespace, id),
    ]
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

fn shown(value: &Value) -> String {
    outside_text(value.as_str().unwrap_or("without a name"))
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
                shown(&ended["reason"])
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
        why.push(format!("its phase is {}", shown(&pod["status"]["phase"])));
    }
    Line::new(
        PieceState::Fail,
        title,
        format!("{workload}-0 is not running: {}", why.join("; ")),
    )
}

/// The end of what a stopped container left, where its error is, escaped;
/// withheld when a word of it looks like a credential.
fn last_words(said: &str) -> String {
    const LIMIT: usize = 400;
    let word = |c: char| c.is_ascii_alphanumeric() || "-_/.".contains(c);
    if said
        .split(|c: char| !word(c))
        .any(crate::substrate::settings::looks_like_credential)
    {
        return "what it said is not shown, since it may hold a credential".into();
    }
    let said = said.trim();
    let cut = said.chars().count().saturating_sub(LIMIT);
    let tail: String = said.chars().skip(cut).collect();
    let mark = if cut > 0 { "…" } else { "" };
    format!("{mark}{}", outside_text(&tail))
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
        .map(|key| outside_text(key))
        .collect()
}

/// What of the pod's and its container's isolation is not the chart's.
fn security(spec: &Spec, workload: &str) -> Vec<String> {
    let mut found = Vec::new();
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

/// What a volume holds, in a form two volumes are compared by.
fn content(volume: &Value) -> String {
    let name = |value: &Value| value.as_str().unwrap_or_default().to_string();
    if let Some(sources) = volume["projected"]["sources"].as_array() {
        let mut parts: Vec<String> = sources
            .iter()
            .flat_map(|source| source.as_object().into_iter().flatten())
            .map(|(kind, source)| {
                let which = match kind.as_str() {
                    "clusterTrustBundle" | "podCertificate" => name(&source["signerName"]),
                    "serviceAccountToken" => name(&source["audience"]),
                    _ => name(&source["name"]),
                };
                format!("{kind} {which}")
            })
            .collect();
        parts.sort();
        return format!("projected {}", parts.join(", "));
    }
    if let Some(secret) = volume["secret"].as_object() {
        return format!("secret {}", name(&secret["secretName"]));
    }
    if let Some(claim) = volume["persistentVolumeClaim"].as_object() {
        return format!("persistentVolumeClaim {}", name(&claim["claimName"]));
    }
    volume
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key.clone())
        .find(|key| key != "name")
        .unwrap_or_default()
}

/// The volumes and mounts of `spec` that are not the chart's.
fn mounts(spec: &Spec, id: &str) -> Vec<String> {
    let workload = workload_name(id);
    let mut volumes: BTreeMap<String, String> = BTreeMap::from([
        (
            "cluster".to_string(),
            content(&json!({"projected": {"sources": [
                {"configMap": {"name": format!("{workload}-install")}},
                {"configMap": {"name": "kube-root-ca.crt"}},
                {"clusterTrustBundle": {"signerName": "servicedns.podcert.ate.dev/identity"}},
                {"podCertificate": {"signerName": "podidentity.podcert.ate.dev/identity"}},
                {"serviceAccountToken": {"audience": "api.ate-system.svc"}},
                {"serviceAccountToken": {}},
            ]}})),
        ),
        (
            "link".to_string(),
            format!("secret {}", server_secret_name(id)),
        ),
        ("tmp".to_string(), "emptyDir".to_string()),
    ]);
    if let Some(claim) = &spec.claim {
        volumes.insert(
            "state".to_string(),
            format!("persistentVolumeClaim {claim}"),
        );
    }
    let mut found = Vec::new();
    for volume in spec.items("volumes") {
        let name = volume["name"].as_str().unwrap_or_default();
        match volumes.remove(name) {
            Some(expected) if expected == content(volume) => {}
            Some(_) => found.push(format!("has another volume {name} than the chart's")),
            None => found.push(format!(
                "has a volume that is not the chart's, {}",
                shown(&volume["name"])
            )),
        }
    }
    found.extend(volumes.keys().map(|name| format!("has no volume {name}")));

    let mut expected: BTreeSet<(String, String, bool)> = [
        ("cluster", "/run/dot-agent-deck/cluster", true),
        ("link", "/run/dot-agent-deck/link", true),
        ("state", "/var/lib/dot-agent-deck", false),
        ("tmp", "/tmp", false),
    ]
    .map(|(name, path, read_only)| (name.to_string(), path.to_string(), read_only))
    .into();
    for mount in spec.container()["volumeMounts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let text = |key: &str| mount[key].as_str().unwrap_or_default().to_string();
        let this = (text("name"), text("mountPath"), mount["readOnly"] == true);
        if !expected.remove(&this) {
            found.push(format!(
                "mounts {} at {}, which the chart does not",
                shown(&mount["name"]),
                shown(&mount["mountPath"])
            ));
        }
    }
    found.extend(
        expected
            .iter()
            .map(|(name, path, _)| format!("does not mount {name} at {path} as the chart does")),
    );
    if spec.container()["volumeDevices"]
        .as_array()
        .is_some_and(|devices| !devices.is_empty())
    {
        found.push("uses a block device".into());
    }
    found
}

/// Whether a Service selects the pod, and an Ingress leads to it.
fn network_line(kubectl: &Kubectl, namespace: &str, labels: &Value) -> Line {
    let title = "Network";
    let services = match kubectl.json(&["get", "services", namespace, "--output=json"]) {
        Ok(services) => services,
        Err(e) => {
            return Line::new(
                PieceState::Fail,
                title,
                format!("the namespace's Services could not be read: {e}"),
            );
        }
    };
    let selecting: Vec<&str> = services["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|service| {
            service["spec"]["selector"]
                .as_object()
                .is_some_and(|selector| {
                    !selector.is_empty() && selector.iter().all(|(key, v)| &labels[key] == v)
                })
        })
        .filter_map(|service| service["metadata"]["name"].as_str())
        .collect();
    if selecting.is_empty() {
        return Line::new(PieceState::Pass, title, "no Service selects the pod");
    }
    let mut message = format!(
        "a Service selects the pod: {}",
        outside_text(&selecting.join(", "))
    );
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
                    outside_text(&leading.join(", "))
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
fn link_keys_line(kubectl: &Kubectl, namespace: &str, id: &str) -> Line {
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
            namespace.into(),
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
                "Check your access with kubectl auth can-i get secrets {namespace}"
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
                "owner" => Some(format!("owned by a {}", outside_text(which))),
                "mark" if is_ownership_mark(which) => Some(outside_text(which)),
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

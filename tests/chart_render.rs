//! PRD #2662 M9b: the Helm chart in `charts/dot-agent-deck`, rendered by the
//! pinned `helm` (`scripts/substrate-kind.sh helm`) and compared with the
//! design's list of what it renders.
//!
//! The test needs `helm`: `DAD_HELM`, else the one the script fetched into
//! `.substrate-kind/bin`, else `helm` on `PATH`. Without one it prints
//! `SKIP:` and passes, unless `DAD_REQUIRE_HELM` is set, as it is in CI's
//! `test` job, which fetches it first.

dot_agent_deck_test_harness::link!();

#[path = "../src/substrate/cluster_deck_files.rs"]
#[allow(dead_code)]
mod cluster_deck_files;

#[cfg(unix)]
#[path = "support/cluster_reads.rs"]
mod cluster_reads;

use spec::spec;
use std::path::{Path, PathBuf};
use std::process::Command;

use dot_agent_deck::cluster_deck_cli::{prepare::values_yaml, server_secret_name};
use dot_agent_deck::substrate::cluster_deck::{
    self, CLUSTER_DIR, CONTROL_API_TOKEN_FILE, ClusterDeck, INSTALL_FILE, KUBERNETES_CA_FILE,
    KUBERNETES_TOKEN_FILE, ROUTER_IDENTITY_FILE, SUBSTRATE_CA_FILE,
};
use dot_agent_deck::substrate::credential_list::CredentialList;
use dot_agent_deck::substrate::settings::CREDENTIAL_TOKENS;
use yaml_rust2::{Yaml, YamlLoader};

const ID: &str = "k7m2q4xa";

fn chart() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("charts/dot-agent-deck")
}

fn digest(c: char) -> String {
    std::iter::repeat_n(c, 64).collect()
}

/// The pinned `helm`, or `None` after saying why the test does not run.
fn helm() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("DAD_HELM").map(PathBuf::from),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join(".substrate-kind/bin/helm")),
    ];
    for path in candidates.into_iter().flatten() {
        if path.is_file() {
            return Some(path);
        }
    }
    if Command::new("helm")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some(PathBuf::from("helm"));
    }
    assert!(
        std::env::var_os("DAD_REQUIRE_HELM").is_none(),
        "DAD_REQUIRE_HELM is set and no helm was found: run scripts/substrate-kind.sh helm"
    );
    println!("SKIP: no helm; run scripts/substrate-kind.sh helm to fetch the pinned one");
    None
}

/// What the user's values file holds after `prepare`, plus the images that
/// `scripts/substrate-kind.sh image` (or a release) names.
fn values(dir: &Path, cpu: &str) -> PathBuf {
    let path = dir.join("values.yaml");
    let mut text = values_yaml(
        "team-deck",
        ID,
        cpu,
        "8Gi",
        Some("fast-ssd"),
        &CredentialList::default(),
    );
    text.push_str(&format!(
        "images:\n  deck: ghcr.io/vfarcic/dot-agent-deck/deck@sha256:{}\n  agent: ghcr.io/vfarcic/dot-agent-deck/agent@sha256:{}\n",
        digest('a'),
        digest('b')
    ));
    std::fs::write(&path, text).unwrap();
    path
}

fn render(helm: &Path, extra: &[&str]) -> Result<String, String> {
    let out = Command::new(helm)
        .args(["template", "team-deck"])
        .arg(chart())
        .args(["--namespace", "team-a"])
        .args(extra)
        .env(
            "HELM_CACHE_HOME",
            std::env::temp_dir().join("dad-helm-cache"),
        )
        .output()
        .unwrap();
    if out.status.success() {
        Ok(String::from_utf8(out.stdout).unwrap())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

fn objects(rendered: &str) -> Vec<Yaml> {
    YamlLoader::load_from_str(rendered)
        .unwrap()
        .into_iter()
        .filter(|doc| !doc.is_null())
        .collect()
}

/// A value by its path: keys and list indexes separated by `:`, since
/// Kubernetes keys hold dots and slashes.
fn get<'a>(yaml: &'a Yaml, path: &str) -> &'a Yaml {
    path.split(':')
        .fold(yaml, |y, key| match key.parse::<usize>() {
            Ok(i) => &y[i],
            Err(_) => &y[key],
        })
}

fn str_at<'a>(yaml: &'a Yaml, path: &str) -> &'a str {
    get(yaml, path)
        .as_str()
        .unwrap_or_else(|| panic!("{path} is not a string: {:?}", get(yaml, path)))
}

/// Scenario: Render the chart with the values file `prepare` writes and two pinned images. It renders exactly a ServiceAccount whose token is not mounted, the install ConfigMap and a one-replica StatefulSet whose volume is deleted with it, and nothing else: no Role, ClusterRole, binding, Secret, Service or namespace. The pod runs as non-root with a read-only root filesystem, no privilege escalation, every capability dropped, no host namespaces, the mesh opt-outs, a liveness probe on the heartbeat and no sleep; it mounts the files the daemon reads under its cluster directory, the link's server Secret, and its own volume; the install file loads as the daemon loads it, and no key material is rendered.
#[spec("substrate/install/007")]
#[test]
fn install_007_the_chart_renders_exactly_the_designs_objects() {
    let Some(helm) = helm() else { return };
    let dir = common::harness_tempdir().unwrap();
    let rendered = render(
        &helm,
        &["--values", values(dir.path(), "2").to_str().unwrap()],
    )
    .unwrap();
    assert!(!rendered.contains("PRIVATE KEY") && !rendered.contains("tls.key"));
    let objects = objects(&rendered);
    let mut kinds: Vec<(&str, &str)> = objects
        .iter()
        .map(|o| (str_at(o, "kind"), str_at(o, "metadata:name")))
        .collect();
    kinds.sort();
    let name = format!("dot-agent-deck-{ID}");
    let install = format!("{name}-install");
    assert_eq!(
        kinds,
        [
            ("ConfigMap", install.as_str()),
            ("ServiceAccount", name.as_str()),
            ("StatefulSet", name.as_str()),
        ]
    );
    for object in &objects {
        assert_eq!(str_at(object, "metadata:namespace"), "team-a");
        assert_eq!(
            str_at(object, "metadata:labels:deck.devopstoolkit.ai/id"),
            ID
        );
        assert_eq!(
            str_at(object, "metadata:labels:deck.devopstoolkit.ai/name"),
            "team-deck"
        );
    }
    let of = |kind: &str| objects.iter().find(|o| str_at(o, "kind") == kind).unwrap();
    let account = of("ServiceAccount");
    assert_eq!(
        get(account, "automountServiceAccountToken").as_bool(),
        Some(false)
    );

    let set = of("StatefulSet");
    assert_eq!(get(set, "spec:replicas").as_i64(), Some(1));
    assert_eq!(
        str_at(set, "spec:persistentVolumeClaimRetentionPolicy:whenDeleted"),
        "Delete"
    );
    let claim = get(set, "spec:volumeClaimTemplates:0");
    assert_eq!(str_at(claim, "spec:accessModes:0"), "ReadWriteOnce");
    assert_eq!(str_at(claim, "spec:resources:requests:storage"), "1Gi");
    assert_eq!(str_at(claim, "spec:storageClassName"), "fast-ssd");
    // A StatefulSet's claims cannot change, so a label that a new version
    // changes would make every upgrade fail (`substrate/kind/051`).
    let labels = get(claim, "metadata:labels").as_hash().unwrap();
    let mut labels: Vec<_> = labels.keys().filter_map(Yaml::as_str).collect();
    labels.sort_unstable();
    assert_eq!(
        labels,
        ["app.kubernetes.io/name", "deck.devopstoolkit.ai/id"],
        "only labels that no upgrade changes"
    );

    let pod = get(set, "spec:template");
    assert!(str_at(pod, "metadata:annotations:checksum/install").len() == 64);
    for (key, value) in [
        ("sidecar.istio.io/inject", "false"),
        ("linkerd.io/inject", "disabled"),
    ] {
        assert_eq!(str_at(pod, &format!("metadata:annotations:{key}")), value);
    }
    let spec = get(pod, "spec");
    assert_eq!(str_at(spec, "serviceAccountName"), name);
    assert_eq!(
        get(spec, "automountServiceAccountToken").as_bool(),
        Some(false)
    );
    for host in ["hostNetwork", "hostPID", "hostIPC"] {
        assert!(get(spec, host).is_badvalue(), "{host} is not set");
    }
    assert_eq!(
        get(spec, "securityContext:runAsNonRoot").as_bool(),
        Some(true)
    );
    let containers = get(spec, "containers").as_vec().unwrap();
    assert_eq!(containers.len(), 1, "one container, no sidecar");
    assert!(get(spec, "initContainers").is_badvalue());
    let deck = &containers[0];
    assert_eq!(
        str_at(deck, "image"),
        format!("ghcr.io/vfarcic/dot-agent-deck/deck@sha256:{}", digest('a'))
    );
    let args: Vec<&str> = get(deck, "args")
        .as_vec()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    // The link half's contract (`dot_agent_deck::cluster_link`): the address
    // the listener takes, where its keys are mounted, and from which Secret.
    let listen = format!("127.0.0.1:{}", dot_agent_deck::cluster_link::LINK_PORT);
    assert_eq!(
        args,
        ["daemon", "serve", "--cluster", "--link-listen", &listen]
    );
    assert!(
        get(deck, "command").is_badvalue(),
        "the image's own entrypoint, no sleep"
    );
    let security = get(deck, "securityContext");
    assert_eq!(
        get(security, "allowPrivilegeEscalation").as_bool(),
        Some(false)
    );
    assert_eq!(
        get(security, "readOnlyRootFilesystem").as_bool(),
        Some(true)
    );
    assert_eq!(get(security, "privileged").as_bool(), Some(false));
    assert_eq!(str_at(security, "capabilities:drop:0"), "ALL");
    let probe: Vec<&str> = get(deck, "livenessProbe:exec:command")
        .as_vec()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(probe, ["/usr/local/bin/dot-agent-deck", "daemon", "alive"]);
    assert!(
        get(deck, "ports").is_badvalue(),
        "the link is on the pod's loopback"
    );

    let mounts: Vec<(&str, &str, bool)> = get(deck, "volumeMounts")
        .as_vec()
        .unwrap()
        .iter()
        .map(|m| {
            (
                str_at(m, "name"),
                str_at(m, "mountPath"),
                get(m, "readOnly").as_bool().unwrap_or(false),
            )
        })
        .collect();
    assert!(
        mounts.contains(&("cluster", CLUSTER_DIR, true)),
        "{mounts:?}"
    );
    assert!(
        mounts.contains(&("link", dot_agent_deck::cluster_link::LINK_DIR, true)),
        "{mounts:?}"
    );
    assert!(
        mounts.contains(&("state", "/var/lib/dot-agent-deck", false)),
        "{mounts:?}"
    );
    let env: Vec<(&str, &str)> = get(deck, "env")
        .as_vec()
        .unwrap()
        .iter()
        .map(|e| (str_at(e, "name"), str_at(e, "value")))
        .collect();
    assert!(
        env.contains(&("HOME", "/var/lib/dot-agent-deck")),
        "{env:?}"
    );
    // `kubectl logs` shows the daemon's log.
    assert!(
        env.contains(&("DOT_AGENT_DECK_LOG", "/dev/stderr")),
        "{env:?}"
    );

    let volumes = get(spec, "volumes").as_vec().unwrap();
    let volume = |name: &str| volumes.iter().find(|v| str_at(v, "name") == name).unwrap();
    assert_eq!(
        str_at(volume("link"), "secret:secretName"),
        server_secret_name(ID)
    );
    let mut paths: Vec<&str> = get(volume("cluster"), "projected:sources")
        .as_vec()
        .unwrap()
        .iter()
        .flat_map(|source| {
            let (_, body) = source.as_hash().unwrap().iter().next().unwrap();
            let mut found = Vec::new();
            for key in ["path", "credentialBundlePath"] {
                if let Some(p) = body[key].as_str() {
                    found.push(p);
                }
            }
            if let Some(items) = body["items"].as_vec() {
                found.extend(items.iter().map(|i| i["path"].as_str().unwrap()));
            }
            found
        })
        .collect();
    paths.sort();
    let mut expected = [
        INSTALL_FILE,
        SUBSTRATE_CA_FILE,
        CONTROL_API_TOKEN_FILE,
        ROUTER_IDENTITY_FILE,
        KUBERNETES_TOKEN_FILE,
        KUBERNETES_CA_FILE,
    ];
    expected.sort();
    assert_eq!(paths, expected, "every file the daemon reads, and no other");

    // The install file loads as the daemon loads it.
    let text = str_at(of("ConfigMap"), "data:install.toml");
    let files = dir.path().join("cluster");
    cluster_deck_files::write(&files, text);
    let deck = ClusterDeck::load(&files).unwrap();
    let install: &cluster_deck::Install = deck.install();
    assert_eq!(install.atespace, name);
    assert_eq!(
        install.agent_image,
        format!(
            "ghcr.io/vfarcic/dot-agent-deck/agent@sha256:{}",
            digest('b')
        )
    );
    assert_eq!(
        (
            install.default_size.cpu.as_str(),
            install.default_size.memory.as_str()
        ),
        ("2", "8Gi")
    );
    assert_eq!(install.control_api, "api.ate-system.svc:443");
    assert_eq!(install.router, "atenet-router.ate-system.svc:8444");
}

/// Scenario: Render the chart with a changed default size, with the CPU written as a YAML number, and with values the schema forbids: no default size, no agent image, an image given by tag alone, a zero CPU, a deck id that is not one, and a key the chart does not have. The changed size changes the pod's checksum, the number renders as the same text, and each forbidden value is refused naming where it is, with nothing rendered.
#[spec("substrate/install/008")]
#[test]
fn install_008_the_charts_schema_requires_a_size_and_pinned_images() {
    let Some(helm) = helm() else { return };
    let dir = common::harness_tempdir().unwrap();
    let file = values(dir.path(), "2");
    let file = file.to_str().unwrap();
    let checksum = |rendered: &str| {
        let objects = objects(rendered);
        let set = objects
            .iter()
            .find(|o| str_at(o, "kind") == "StatefulSet")
            .unwrap();
        str_at(set, "spec:template:metadata:annotations:checksum/install").to_string()
    };
    let base = render(&helm, &["--values", file]).unwrap();
    let bigger = render(
        &helm,
        &["--values", file, "--set-string", "defaultSize.cpu=4"],
    )
    .unwrap();
    assert_ne!(
        checksum(&base),
        checksum(&bigger),
        "a new size replaces the pod"
    );
    let number = render(&helm, &["--values", file, "--set", "defaultSize.cpu=2"]).unwrap();
    assert_eq!(
        checksum(&base),
        checksum(&number),
        "cpu: 2 and cpu: \"2\" are one size"
    );
    let millions = render(
        &helm,
        &["--values", file, "--set", "defaultSize.cpu=2000000"],
    )
    .unwrap();
    assert!(millions.contains("cpu = \"2000000\""), "no exponent");

    let tag = "ghcr.io/vfarcic/dot-agent-deck/agent:1.0";
    for (args, where_) in [
        (vec!["--set", "defaultSize=null"], "defaultSize"),
        (vec!["--set", "images.agent=null"], "images"),
        (
            vec!["--set", &format!("images.agent={tag}")],
            "/images/agent",
        ),
        (
            vec!["--set-string", "defaultSize.cpu=0"],
            "/defaultSize/cpu",
        ),
        (vec!["--set", "deck.id=K7M2Q4XA"], "/deck/id"),
        (vec!["--set", "deck.image=x"], "image"),
    ] {
        let mut all = vec!["--values", file];
        all.extend(args.iter().copied());
        let why = render(&helm, &all).unwrap_err();
        assert!(why.contains(where_), "{args:?} → {why}");
    }
    let empty = dir.path().join("empty.yaml");
    std::fs::write(&empty, "{}\n").unwrap();
    let why = render(&helm, &["--values", empty.to_str().unwrap()]).unwrap_err();
    assert!(why.contains("schema"), "{why}");
}

/// `yaml` as the JSON the API server answers it with.
#[cfg(unix)]
fn as_json(yaml: &Yaml) -> serde_json::Value {
    use serde_json::{Value, json};
    match yaml {
        Yaml::Integer(n) => json!(n),
        Yaml::Boolean(b) => json!(b),
        Yaml::String(s) | Yaml::Real(s) => json!(s),
        Yaml::Array(items) => items.iter().map(as_json).collect(),
        Yaml::Hash(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.as_str().unwrap().to_string(), as_json(value)))
                .collect(),
        ),
        _ => Value::Null,
    }
}

/// Scenario: Render the chart with `helm template`, hand its StatefulSet and the pod it makes to a stand-in `kubectl`, and run `cluster-deck verify`. Every line passes, so what `verify` takes for the chart's is what the chart renders.
#[cfg(unix)]
#[spec("substrate/install/026")]
#[test]
fn install_026_the_rendered_chart_passes_verify() {
    let Some(helm) = helm() else { return };
    let dir = common::harness_tempdir().unwrap();
    let file = values(dir.path(), "2");
    let rendered = render(&helm, &["--values", file.to_str().unwrap()]).unwrap();
    // Kubernetes reads a file mode such as 0440 as octal, as YAML 1.1 does;
    // this file's parser is of YAML 1.2, where it is the decimal 440.
    let rendered: String = rendered
        .lines()
        .map(|line| match line.split_once("Mode: 0") {
            Some((key, mode)) => {
                let mode = u32::from_str_radix(mode.trim(), 8).expect("an octal file mode");
                format!("{key}Mode: {mode}\n")
            }
            None => format!("{line}\n"),
        })
        .collect();
    let set = objects(&rendered)
        .iter()
        .find(|object| str_at(object, "kind") == "StatefulSet")
        .map(as_json)
        .unwrap();
    let cluster = cluster_reads::Reads::with_deck();
    cluster.set_decks("sets", &[&set]);
    cluster.set("set", &set.to_string());
    cluster.set("pod", &cluster_reads::pod(&set).to_string());
    let out = cluster.cluster_deck("verify", &[]);
    let said = cluster_reads::text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(said.lines().all(|l| l.starts_with("[ok  ] ")), "{said}");
}

/// A stand-in `kubectl` for `prepare` in a cluster where deck `k7m2q4xa`
/// is already prepared: it answers reads and refuses any write.
#[cfg(unix)]
const PREPARED_STUB: &str = r#"#!/bin/bash
case " $* " in
  *" get secrets,statefulsets "*) echo k7m2q4xa ;;
  *" get clustertrustbundles "*) echo servicedns.podcert.ate.dev/identity ;;
  *" get deployment ate-api-server "*) echo 'ghcr.io/agent-substrate/ateapi:v1.0.1@sha256:0123' ;;
  *" get namespace "*) printf 'team-a|true' ;;
  *" get secrets "*" owner=helm,"*) ;;
  *" get secrets "*) printf 'dot-agent-deck-k7m2q4xa-link-server\ndot-agent-deck-k7m2q4xa-link-client\n' ;;
  *) echo "the stand-in kubectl refuses: $*" >&2; exit 3 ;;
esac
"#;

/// Run the built `cluster-deck prepare` with `args` after the target, with
/// `kubectl` the program named, and answer its exit and what it printed.
#[cfg(unix)]
fn prepare(dir: &Path, kubectl: &Path, name: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(common::contained_deck_binary())
        .args([
            "cluster-deck",
            "prepare",
            "--context",
            "kind-dev",
            "--namespace",
            "team-a",
            "--name",
            name,
        ])
        .args(args)
        .env_clear()
        .env("HOME", dir)
        .env("PATH", "/usr/bin:/bin")
        .env("DOT_AGENT_DECK_KUBECTL", kubectl)
        .env("DOT_AGENT_DECK_STATE_DIR", dir.join("state"))
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// Scenario: Run `cluster-deck prepare` for decks named `team-deck`, `true`, `123` and `null`, the last with the storage class `123`, then render the chart with each values file it wrote. Every render succeeds, and the deck's name and the storage class reach the rendered objects as the strings typed.
#[cfg(unix)]
#[spec("substrate/install/012")]
#[test]
fn install_012_names_that_read_as_other_yaml_types_stay_strings() {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(helm) = helm() else { return };
    let dir = common::harness_tempdir().unwrap();
    let kubectl = dir.path().join("kubectl");
    std::fs::write(&kubectl, PREPARED_STUB).unwrap();
    std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
    for (name, class) in [
        ("team-deck", None),
        ("true", None),
        ("123", None),
        ("null", Some("123")),
    ] {
        let values = dir.path().join(format!("{name}.yaml"));
        let mut args = vec![
            "--cpu",
            "2",
            "--memory",
            "8Gi",
            "--values-file",
            values.to_str().unwrap(),
        ];
        if let Some(class) = class {
            args.extend(["--storage-class", class]);
        }
        let (ok, said) = prepare(dir.path(), &kubectl, name, &args);
        assert!(ok, "{name}: {said}");
        let rendered = render(
            &helm,
            &[
                "--values",
                values.to_str().unwrap(),
                "--set-string",
                &format!("images.deck=r.example/deck@sha256:{}", digest('a')),
                "--set-string",
                &format!("images.agent=r.example/agent@sha256:{}", digest('b')),
            ],
        )
        .unwrap_or_else(|why| panic!("{name}: {why}"));
        let objects = objects(&rendered);
        for object in &objects {
            assert_eq!(
                str_at(object, "metadata:labels:deck.devopstoolkit.ai/name"),
                name
            );
        }
        if let Some(class) = class {
            let set = objects
                .iter()
                .find(|o| str_at(o, "kind") == "StatefulSet")
                .unwrap();
            assert_eq!(
                str_at(set, "spec:volumeClaimTemplates:0:spec:storageClassName"),
                class
            );
        }
    }
}

/// The CPU and memory amounts the deck, `prepare` and the chart all take or
/// all refuse: `true` when they take it.
/// What the deck, `prepare` and the chart do with one size of
/// [`CPU_CASES`] or [`MEMORY_CASES`].
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    /// All three take it.
    Takes,
    /// All three refuse it.
    Refused,
    /// Its form is valid but its millicores or bytes do not fit the number
    /// the deck counts them in: the deck and `prepare` refuse it, and the
    /// chart, whose schema checks the form only, renders it for the deck to
    /// refuse at its start.
    TooLarge,
}
#[cfg(unix)]
use Size::{Refused, Takes, TooLarge};
#[cfg(unix)]
const CPU_CASES: &[(&str, Size)] = &[
    ("2", Takes),
    ("1.5", Takes),
    ("0.5", Takes),
    ("0.001", Takes),
    ("500m", Takes),
    ("1m", Takes),
    ("999999999999999", Takes),
    ("1000000000000000", Takes),
    ("9223372036854775.807", Takes),
    ("9223372036854775807m", Takes),
    ("0", Refused),
    ("0.0", Refused),
    ("0m", Refused),
    ("0.0001", Refused),
    ("0.0004", Refused),
    ("1e3", Refused),
    ("-1", Refused),
    ("+2", Refused),
    (".5", Refused),
    ("2.", Refused),
    ("1.5m", Refused),
    ("two", Refused),
    ("inf", Refused),
    ("NaN", Refused),
    ("9999999999999999", TooLarge),
    ("9223372036854775.808", TooLarge),
    ("9223372036854775808m", TooLarge),
    ("02", Takes),
    ("00.5", Takes),
    ("0000000000000000000002", Takes),
    ("1.0000", Refused),
];
#[cfg(unix)]
const MEMORY_CASES: &[(&str, Size)] = &[
    ("8Gi", Takes),
    ("512Mi", Takes),
    ("1.5Gi", Takes),
    ("4G", Takes),
    ("1", Takes),
    ("0.5Ki", Takes),
    ("0.001K", Takes),
    ("1048576", Takes),
    ("1000000000000000000", Takes),
    ("976562500000000Ki", Takes),
    ("9223372036854775807", Takes),
    ("8388607.999Ti", Takes),
    ("0", Refused),
    ("0Gi", Refused),
    ("0.1", Refused),
    ("1.5", Refused),
    ("0.0001K", Refused),
    ("1e3", Refused),
    ("1e3Gi", Refused),
    ("-1Gi", Refused),
    ("4GB", Refused),
    ("8gi", Refused),
    ("1Pi", Refused),
    ("lots", Refused),
    ("9999999999999999999", TooLarge),
    ("9223372036854775808", TooLarge),
    ("8388608Ti", TooLarge),
    ("08Gi", Takes),
    ("000000000000000000008Gi", Takes),
    ("1.0625Gi", Refused),
];

/// Scenario: Read the chart's schema and find the deck's own CPU and memory patterns in it, and the largest whole number of cores it takes. Then give each CPU and memory amount of one table to the deck's own check, to `cluster-deck prepare` and to the chart. Amounts the deck refuses for their form (zero, more than three decimals, a fraction of a byte, an exponent, a sign, a unit it does not know) are refused by `prepare` before it runs kubectl and by the chart's schema before anything renders; an amount too large for the deck to count, in any form, is refused by the deck and `prepare`, and the chart, whose schema checks the form only, renders it for the deck to refuse at its start; every other amount, leading zeros included, is taken by all three.
#[cfg(unix)]
#[spec("substrate/install/013")]
#[test]
fn install_013_the_deck_prepare_and_the_chart_check_the_same_size_forms() {
    use dot_agent_deck::substrate::settings::{
        CPU_PATTERN, CPU_ZERO_PATTERN, MEMORY_PATTERN, MEMORY_ZERO_PATTERN, validate_value,
    };
    // One definition: the schema carries the deck's own patterns.
    let schema: serde_json::Value =
        serde_json::from_slice(&std::fs::read(chart().join("values.schema.json")).unwrap())
            .unwrap();
    let size = &schema["properties"]["defaultSize"]["properties"];
    let cpu = &size["cpu"]["oneOf"][1];
    assert_eq!(cpu["pattern"], CPU_PATTERN);
    // A whole number of cores reaches the chart through YAML, whose readers
    // keep whole numbers exactly up to 2^53 - 1; a larger one is a string.
    assert_eq!(size["cpu"]["oneOf"][0]["maximum"], (1u64 << 53) - 1);
    assert_eq!(cpu["not"]["pattern"], CPU_ZERO_PATTERN);
    assert_eq!(size["memory"]["pattern"], MEMORY_PATTERN);
    assert_eq!(size["memory"]["not"]["pattern"], MEMORY_ZERO_PATTERN);

    let Some(helm) = helm() else { return };
    let dir = common::harness_tempdir().unwrap();
    let file = values(dir.path(), "2");
    let file = file.to_str().unwrap();
    let nowhere = dir.path().join("no-kubectl");
    let values_out = dir.path().join("out.yaml");
    for (key, flag, cases) in [
        ("size.cpu", "--cpu", CPU_CASES),
        ("size.memory", "--memory", MEMORY_CASES),
    ] {
        for (value, size) in cases {
            let deck = validate_value(key, value).is_ok();
            let (cpu, memory) = if key == "size.cpu" {
                (*value, "8Gi")
            } else {
                ("2", *value)
            };
            // `--cpu=-1`, so the value is never read as an option.
            let (_, said) = prepare(
                dir.path(),
                &nowhere,
                "team-deck",
                &[
                    &format!("--cpu={cpu}"),
                    &format!("--memory={memory}"),
                    "--values-file",
                    values_out.to_str().unwrap(),
                ],
            );
            let prepared = !said.contains(&format!("{flag}:"));
            if prepared {
                assert!(
                    said.contains("kubectl was not found"),
                    "{key}={value}: the size passed, so prepare went on to kubectl: {said}"
                );
            }
            let set = format!("defaultSize.{}={value}", key.trim_start_matches("size."));
            let chart = render(&helm, &["--values", file, "--set-string", &set]).is_ok();
            let expected = match size {
                Takes => (true, true, true),
                Refused => (false, false, false),
                TooLarge => (false, false, true),
            };
            assert_eq!(
                (deck, prepared, chart),
                expected,
                "{key}={value}: (deck, prepare, chart)"
            );
            if *size == TooLarge {
                let why = validate_value(key, value).unwrap_err();
                assert!(
                    why.contains("too large: the deck counts"),
                    "{key}={value}: {why}"
                );
            }
        }
    }
}

/// The install file in a rendered chart, as the daemon reads it.
fn installed_list(rendered: &str) -> CredentialList {
    let objects = objects(rendered);
    let map = objects
        .iter()
        .find(|o| str_at(o, "kind") == "ConfigMap")
        .unwrap();
    CredentialList::from_install_file(str_at(map, "data:install.toml")).unwrap()
}

/// A row's fields as the values file and the install file name them; a custom
/// row's follow its Secret in `reference`, as `--credential` takes them.
fn row_fields(purpose: &str, reference: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut parts = reference.split(',');
    let mut fields = serde_json::Map::new();
    fields.insert("for".into(), purpose.into());
    fields.insert("secret".into(), parts.next().unwrap().into());
    for part in parts {
        let (key, value) = part.split_once('=').unwrap();
        fields.insert(key.into(), value.into());
    }
    fields
}

/// Scenario: Give the same credentials to `cluster-deck prepare`, to the chart and to the daemon: none, one, and many at once, then each wrong row, and a made-up token of every kind the deck knows in each place of a row. What one accepts all three accept, the rendered install file holds exactly the rows given, in order, and a new row changes the pod's checksum; what one refuses all three refuse, a 17th credential for one host among them, and no reason holds the token.
#[spec("substrate/creds/018")]
#[test]
fn creds_018_the_chart_prepare_and_the_daemon_take_the_same_credentials() {
    let Some(helm) = helm() else { return };
    let dir = common::harness_tempdir().unwrap();
    let base = values(dir.path(), "2");
    let base = base.to_str().unwrap();
    let file = dir.path().join("credentials.yaml");
    let render_rows = |rows: &[(&str, &str)]| {
        let rows: Vec<serde_json::Value> = rows
            .iter()
            .map(|(purpose, reference)| serde_json::Value::Object(row_fields(purpose, reference)))
            .collect();
        let text = serde_json::json!({ "credentials": rows }).to_string();
        std::fs::write(&file, text).unwrap();
        render(
            &helm,
            &["--values", base, "--values", file.to_str().unwrap()],
        )
    };
    let flags = |rows: &[(&str, &str)]| {
        let flags: Vec<String> = rows.iter().map(|(f, s)| format!("{f}={s}")).collect();
        CredentialList::from_flags(&flags)
    };
    let in_file = |rows: &[(&str, &str)]| {
        let rows: Vec<String> = rows
            .iter()
            .map(|(purpose, reference)| {
                let fields: Vec<String> = row_fields(purpose, reference)
                    .iter()
                    .map(|(key, value)| format!("{key} = {value}"))
                    .collect();
                format!("{{ {} }}", fields.join(", "))
            })
            .collect();
        CredentialList::from_install_file(&format!("credentials = [{}]", rows.join(", ")))
    };
    let checksum = |rendered: &str| {
        let objects = objects(rendered);
        let set = objects
            .iter()
            .find(|o| str_at(o, "kind") == "StatefulSet")
            .unwrap();
        str_at(set, "spec:template:metadata:annotations:checksum/install").to_string()
    };

    let key = (
        "anthropic",
        "dad-secrets/anthropic/ANTHROPIC_API_KEY-v1.txt",
    );
    let many = [
        ("claude-subscription", "dad-secrets/claude/token"),
        key,
        ("openai", "1ns/open.ai/api.key-1"),
        ("git:github.com", "sk-prod/sk-team"),
        ("git:sk-git.internal.example.com", "dad-secrets/git.lab"),
        (
            "custom:openrouter.ai",
            "dad-secrets/openrouter/key,env=OPENROUTER_API_KEY",
        ),
        (
            "custom:models.example.com",
            "dad-secrets/own/key,prefix=Token ,env=MODELS_KEY",
        ),
        (
            "custom:models.example.com",
            "dad-secrets/own/tenant,header=x-tenant,prefix=,env=TENANT_KEY",
        ),
    ];
    let mut sums = Vec::new();
    for rows in [&[][..], &[key], &many] {
        let rendered = render_rows(rows).unwrap();
        let list = flags(rows).unwrap();
        assert_eq!(installed_list(&rendered), list);
        assert_eq!(in_file(rows).unwrap(), list);
        let given: Vec<(String, String)> = list
            .rows()
            .iter()
            .map(|row| (row.purpose.to_string(), row.reference()))
            .collect();
        let wanted: Vec<(String, String)> = rows
            .iter()
            .map(|(f, s)| (f.to_string(), s.to_string()))
            .collect();
        assert_eq!(given, wanted);
        assert_eq!(objects(&rendered).len(), 3, "the list adds no object");
        sums.push(checksum(&rendered));
        // The values file prepare writes renders the same list.
        let own = dir.path().join("own.yaml");
        std::fs::write(&own, values_yaml("team-deck", ID, "2", "8Gi", None, &list)).unwrap();
        let rendered = render(
            &helm,
            &["--values", base, "--values", own.to_str().unwrap()],
        )
        .unwrap();
        assert_eq!(installed_list(&rendered), list);
    }
    sums.dedup();
    assert_eq!(sums.len(), 3, "a changed list replaces the pod");

    // Substrate takes 16 credentials for one host, the git row's among them.
    let full: Vec<String> = (1..=16)
        .map(|n| format!("a/b/c,header=x-key-{n},env=KEY_{n}"))
        .collect();
    let mut rows = vec![("git:git.example.com", "a/b")];
    rows.extend(full.iter().map(|r| ("custom:git.example.com", r.as_str())));
    let list = flags(&rows[..16]).unwrap();
    assert_eq!(in_file(&rows[..16]).unwrap(), list);
    assert_eq!(installed_list(&render_rows(&rows[..16]).unwrap()), list);
    for refused in [
        flags(&rows).unwrap_err(),
        in_file(&rows).unwrap_err(),
        render_rows(&rows).unwrap_err(),
    ] {
        assert!(
            refused.contains("git.example.com") && refused.contains("16 credentials"),
            "{refused}"
        );
    }

    let long_host = format!("git:{}.example.com", "n".repeat(64));
    let long_ns = format!("{}/openai/api-key", "n".repeat(64));
    let long_secret = format!("ns/{}/api-key", "n".repeat(254));
    let long_key = format!("ns/openai/{}", "k".repeat(254));
    let long_prefix = format!("a/b/c,prefix={},env=K", "p".repeat(65));
    const X: &str = "custom:x.example.com";
    let refused: Vec<Vec<(&str, &str)>> = vec![
        vec![("gemini", "a/b/c")],
        vec![("", "a/b/c")],
        vec![("git:", "a/b")],
        vec![("git:github", "a/b")],
        vec![("git:10.0.0.1", "a/b")],
        vec![("git:*.example.com", "a/b")],
        vec![("git:https://github.com", "a/b")],
        vec![("git:github.com:443", "a/b")],
        vec![("git:-x.example.com", "a/b")],
        vec![(&long_host, "a/b")],
        vec![("git:api.github.com", "a/b")],
        vec![("git:api.anthropic.com", "a/b")],
        vec![("git:api.openai.com", "a/b")],
        vec![("git:github.com", "a/b/c")],
        vec![("git:github.com", "a")],
        vec![("openai", "")],
        vec![("openai", "a/b")],
        vec![("openai", "a/b/c/d")],
        vec![("openai", "A/b/c")],
        vec![("openai", "a.b/b/c")],
        vec![("openai", "a/B_c/c")],
        vec![("openai", "a/b..c/c")],
        vec![("openai", "a/b/..")],
        vec![("openai", "a/b/.")],
        vec![("openai", "a/b/..c")],
        vec![("openai", "a/b/c d")],
        vec![("openai", "a/b/c\n")],
        vec![("openai", "a/b/c\" }")],
        vec![("openai", &long_ns)],
        vec![("openai", &long_secret)],
        vec![("openai", &long_key)],
        vec![("openai", "a/b/c"), ("openai", "a/b/d")],
        vec![("git:github.com", "a/b"), ("git:github.com", "a/b")],
        vec![("openai", "a/b/c,env=K")],
        vec![("custom:", "a/b/c,env=K")],
        vec![("custom:gateway", "a/b/c,env=K")],
        vec![("custom:10.0.0.1", "a/b/c,env=K")],
        vec![("custom:*.example.com", "a/b/c,env=K")],
        vec![("custom:x.example.com:443", "a/b/c,env=K")],
        vec![(X, "a/b,env=K")],
        vec![(X, "a/b/c")],
        vec![(X, "a/b/c,env=")],
        vec![(X, "a/b/c,env=1K")],
        vec![(X, "a/b/c,env=MY-KEY")],
        vec![(X, "a/b/c,env=K,port=1")],
        vec![(X, "a/b/c,env=K,header=")],
        vec![(X, "a/b/c,env=K,header=x key")],
        vec![(X, "a/b/c,env=K,prefix= x")],
        vec![(X, "a/b/c,env=K,prefix=\"x")],
        vec![(X, &long_prefix)],
        vec![(X, "a/b/c,env=K"), (X, "a/b/d,header=Authorization,env=L")],
        vec![(X, "a/b/c,env=K"), ("custom:y.example.com", "a/b/c,env=K")],
        vec![
            ("custom:api.anthropic.com", "a/b/c,header=X-Api-Key,env=K"),
            key,
        ],
        vec![
            ("claude-subscription", "a/b/c"),
            ("custom:api.anthropic.com", "a/b/c,env=K"),
        ],
        vec![
            ("openai", "a/b/c"),
            ("custom:api.openai.com", "a/b/c,env=K"),
        ],
        vec![
            ("git:github.com", "a/b"),
            ("custom:api.github.com", "a/b/c,env=K"),
        ],
        vec![("git:x.example.com", "a/b"), (X, "a/b/c,env=K")],
        vec![key, (X, "a/b/c,env=ANTHROPIC_API_KEY")],
        vec![
            ("claude-subscription", "a/b/c"),
            (X, "a/b/c,env=CLAUDE_CODE_OAUTH_TOKEN"),
        ],
        vec![("openai", "a/b/c"), (X, "a/b/c,env=OPENAI_API_KEY")],
        vec![("openai", "a/b/c"), (X, "a/b/c,env=CODEX_API_KEY")],
        vec![("git:github.com", "a/b"), (X, "a/b/c,env=GH_TOKEN")],
    ];
    // Each name the deck, the loader or HTTP keeps for itself.
    let kept: Vec<String> = [
        "DOT_AGENT_DECK_PANE_ID",
        "GIT_CONFIG_COUNT",
        "LD_TRACE_LOADED_OBJECTS",
        "NODE_EXTRA_CA_CERTS",
        "SSL_CERT_FILE",
        "GIT_SSL_CAINFO",
        "HOME",
        "PATH",
        "SHELL",
        "TERM",
        "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION",
        "AGY_CLI_OSC7501",
    ]
    .map(|name| format!("a/b/c,env={name}"))
    .into_iter()
    .chain(
        [
            "Host",
            "connection",
            "content-encoding",
            "content-length",
            "content-type",
            "expect",
            "keep-alive",
            "proxy-authenticate",
            "proxy-authorization",
            "proxy-connection",
            "te",
            "trailer",
            "Transfer-Encoding",
            "upgrade",
            "via",
        ]
        .map(|name| format!("a/b/c,header={name},env=K")),
    )
    .collect();
    let refused = refused
        .into_iter()
        .chain(kept.iter().map(|reference| vec![(X, reference.as_str())]))
        .collect::<Vec<_>>();
    for rows in &refused {
        assert!(flags(rows).is_err(), "prepare took {rows:?}");
        assert!(in_file(rows).is_err(), "the daemon took {rows:?}");
        let why = render_rows(rows).expect_err("the chart took a wrong row");
        assert!(why.contains("credentials"), "{rows:?}: {why}");
    }

    for (prefix, min) in CREDENTIAL_TOKENS {
        let token = format!("{prefix}{}", "fake0token1".repeat(min / 11 + 1));
        for (purpose, secret) in [
            (token.clone(), "ns/secret/key".to_string()),
            (format!("git:{token}.example.com"), "ns/secret".into()),
            ("anthropic".into(), token.clone()),
            ("openai".into(), format!("{token}/secret/key")),
            ("openai".into(), format!("ns/{token}/key")),
            ("claude-subscription".into(), format!("ns/secret/{token}")),
            ("git:github.com".into(), format!("ns/{token}")),
            (format!("custom:{token}.example.com"), "a/b/c,env=K".into()),
            (X.into(), format!("ns/secret/{token},env=K")),
            (X.into(), format!("ns/secret/key,env={token}")),
            (X.into(), format!("ns/secret/key,header={token},env=K")),
            (
                X.into(),
                format!("ns/secret/key,prefix=Bearer {token},env=K"),
            ),
        ] {
            let rows = [(purpose.as_str(), secret.as_str())];
            for why in [
                flags(&rows).expect_err("prepare took a token"),
                in_file(&rows).expect_err("the daemon took a token"),
                render_rows(&rows).expect_err("the chart took a token"),
            ] {
                assert!(!why.contains("fake0token1"), "{prefix}: {why}");
            }
        }
    }
}

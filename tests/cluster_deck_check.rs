//! PRD #2662 M9c: `cluster-deck check`, `cluster-deck verify` and `remote
//! list --discover` against a stand-in `kubectl` that only answers reads.
#![cfg(unix)]

dot_agent_deck_test_harness::link!();

#[path = "support/cluster_reads.rs"]
mod cluster_reads;

use cluster_reads::{ID, Reads, secret_facts, statefulset, text};
use serde_json::{Value, json};
use spec::spec;

/// One change to a pretend cluster, and what it is called.
/// What a case plants in the stand-in cluster.
type Plant = Box<dyn Fn(&Reads)>;
type Change = (&'static str, Plant, &'static str);

/// Made-up tokens, one of each kind the deck knows by its shape, which are
/// valid Kubernetes names as far as their kind allows.
fn tokens() -> Vec<String> {
    dot_agent_deck::substrate::settings::CREDENTIAL_TOKENS
        .iter()
        .map(|(prefix, min)| {
            let filler = "x7k2m9q4".repeat(min / 8 + 1);
            format!("{prefix}{}", &filler[..min - prefix.len()])
        })
        .collect()
}

/// `kubectl` ran, each time with the context and to read.
fn only_read(cluster: &Reads) {
    let calls = cluster.calls();
    assert!(!calls.is_empty());
    for call in calls {
        let mut words = call.split(' ');
        assert_eq!(words.next(), Some("--context=kind-dev"), "{call}");
        let verb = words.next().unwrap();
        assert!(["get", "auth", "version"].contains(&verb), "{call}");
    }
}

/// The line of `said` that starts with `[mark] title:`, or a panic.
fn line<'a>(said: &'a str, mark: &str, title: &str) -> &'a str {
    said.lines()
        .find(|line| line.starts_with(&format!("[{mark}] {title}: ")))
        .unwrap_or_else(|| panic!("no [{mark}] {title} in:\n{said}"))
}

/// Scenario: Run `cluster-deck check` against a cluster with a supported Substrate, every permission, a default StorageClass, no deck, and two ready workers. It prints six lines, none failed, with the Substrate version, the StorageClass and the size suggestion worked out from the workers, exits 0, names the context in every kubectl call and only ever reads.
#[spec("substrate/install/017")]
#[test]
fn install_017_check_passes_a_ready_cluster_and_only_reads() {
    let cluster = Reads::new();
    let out = cluster.cluster_deck("check", &[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert_eq!(said.lines().count(), 6, "{said}");
    assert!(line(&said, "ok  ", "Cluster").contains("Kubernetes v1.36.1"));
    assert!(line(&said, "ok  ", "Substrate").contains("version v1.0.1"));
    assert!(line(&said, "ok  ", "Permission to install").contains("namespace team-a"));
    assert!(line(&said, "ok  ", "Storage").contains("default StorageClass standard"));
    assert!(line(&said, "ok  ", "Name").contains("team-deck is free"));
    assert!(
        line(&said, "note", "Agent size")
            .contains("2 workers of 8 CPU and 32Gi: 3 CPU and 14Gi lets two agents share a worker"),
        "{said}"
    );
    only_read(&cluster);
}

/// Scenario: Run `cluster-deck check` against clusters that each lack one thing: kubectl itself, an answer, a trusted certificate, an accepted sign-in, Substrate, a supported major, a readable version, a permission, a default StorageClass, the chosen StorageClass, a free name, or readable workers. Each time that thing's own line says it, in the state and with the exit code the problem has, and the other lines are still printed.
#[spec("substrate/install/018")]
#[test]
fn install_018_check_says_each_problem_on_its_own_line() {
    let fail = |name: &'static str, said: &'static str| -> Box<dyn Fn(&Reads)> {
        Box::new(move |c: &Reads| c.fail(name, said))
    };
    let set = |name: &'static str, content: &'static str| -> Box<dyn Fn(&Reads)> {
        Box::new(move |c: &Reads| c.set(name, content))
    };
    // What is planted, how, and what each expected line starts with.
    let cases: Vec<(Change, &str, i32, &[&str])> = vec![
        (
            (
                "kubectl is missing",
                Box::new(|c: &Reads| std::fs::remove_file(c.root.join("bin/kubectl")).unwrap()),
                "kubectl was not found",
            ),
            "FAIL] Cluster",
            1,
            &[],
        ),
        (
            (
                "unreachable",
                fail(
                    "version",
                    "Unable to connect to the server: dial tcp 10.0.0.1:443: i/o timeout",
                ),
                "dial tcp 10.0.0.1:443",
            ),
            "FAIL] Cluster",
            1,
            &[],
        ),
        (
            (
                "TLS",
                fail(
                    "version",
                    "Unable to connect to the server: x509: certificate signed by unknown authority \u{1b}]52;c;REVB\u{7}",
                ),
                "unknown authority \\u{1b}]52;c;REVB\\u{7}",
            ),
            "FAIL] Cluster",
            1,
            &[],
        ),
        (
            (
                "refused",
                fail(
                    "version",
                    "error: You must be logged in to the server (Unauthorized)",
                ),
                "must be logged in",
            ),
            "FAIL] Cluster",
            1,
            &[],
        ),
        (
            (
                "no trust bundle",
                set("bundles", ""),
                "not installed: the cluster has no trust bundle",
            ),
            "FAIL] Substrate",
            1,
            &[],
        ),
        (
            (
                "no ClusterTrustBundles",
                fail(
                    "bundles",
                    "error: the server doesn't have a resource type \"clustertrustbundles\"",
                ),
                "does not serve ClusterTrustBundles",
            ),
            "FAIL] Substrate",
            1,
            &[],
        ),
        (
            (
                "another major",
                set(
                    "images",
                    "ghcr.io/agent-substrate/ateapi:v2.3.0@sha256:01\n",
                ),
                "Substrate v2.3.0, and this DOT Deck",
            ),
            "FAIL] Substrate",
            1,
            &[],
        ),
        (
            (
                "a source build",
                set("images", "localhost:5001/ateapi@sha256:01\n"),
                "pinned by digest only",
            ),
            "warn] Substrate",
            3,
            &[],
        ),
        (
            (
                "an unreadable Deployment",
                fail(
                    "images",
                    "Error from server (Forbidden): deployments.apps \"ate-api-server\" is forbidden",
                ),
                "could not be read",
            ),
            "warn] Substrate",
            3,
            &[],
        ),
        (
            (
                "two permissions",
                Box::new(|c: &Reads| {
                    c.set("namespace", "");
                    c.set("denied", "create namespaces\ncreate statefulsets.apps\n");
                }),
                "you may not create namespaces, or create StatefulSets in namespace team-a",
            ),
            "FAIL] Permission to install",
            1,
            &[],
        ),
        (
            (
                "creating Secrets but not reading them",
                Box::new(|c: &Reads| {
                    c.set("denied", "get secrets\n");
                }),
                "you may not get Secrets in namespace team-a",
            ),
            "FAIL] Permission to install",
            1,
            &[],
        ),
        (
            (
                "what helm does beside creating",
                Box::new(|c: &Reads| {
                    c.set("denied", "update secrets\npatch configmaps\n");
                }),
                "you may not update Secrets in namespace team-a, or patch ConfigMaps in namespace team-a",
            ),
            "FAIL] Permission to install",
            1,
            &[],
        ),
        (
            (
                "reading the pod and the Services, and the port-forward",
                Box::new(|c: &Reads| {
                    c.set(
                        "denied",
                        "get pods\nlist services\ncreate pods/portforward\n",
                    );
                }),
                "you may not get Pods in namespace team-a, or list Services in namespace team-a, or port-forward to Pods in namespace team-a",
            ),
            "FAIL] Permission to install",
            1,
            &[],
        ),
        (
            (
                "another app's Helm release of the name",
                set(
                    "releases",
                    r#"{"items":[{"metadata":{"name":"sh.helm.release.v1.team-deck.v1"}}]}"#,
                ),
                "already has a Helm release named team-deck that is not this deck's, and installing would replace it: choose another name",
            ),
            "FAIL] Name",
            1,
            &[],
        ),
        (
            (
                "the label",
                Box::new(|c: &Reads| {
                    c.set("namespace", "team-a|");
                    c.set("denied", "patch namespace/team-a\n");
                }),
                "you may not label namespace team-a",
            ),
            "FAIL] Permission to install",
            1,
            &[],
        ),
        (
            (
                "no default class",
                Box::new(|c: &Reads| {
                    c.change("classes", |v| {
                        v["items"][1]["metadata"]["annotations"] = Value::Null;
                    });
                }),
                "no StorageClass is the default and none was chosen: the cluster has fast-ssd, standard",
            ),
            "FAIL] Storage",
            1,
            &[],
        ),
        (
            (
                "two default classes",
                Box::new(|c: &Reads| {
                    c.change("classes", |v| {
                        for (i, made) in ["2026-02-01T08:00:00Z", "2026-01-05T09:00:00Z"]
                            .into_iter()
                            .enumerate()
                        {
                            let meta = &mut v["items"][i]["metadata"];
                            meta["creationTimestamp"] = json!(made);
                            meta["annotations"] =
                                json!({"storageclass.kubernetes.io/is-default-class": "true"});
                        }
                        v["items"].as_array_mut().unwrap().reverse();
                    });
                }),
                "default StorageClass fast-ssd, the newest of the 2 marked as the default",
            ),
            "ok  ] Storage",
            0,
            &[],
        ),
        (
            (
                "an unreadable trust bundle",
                fail("bundles", "clustertrustbundles is forbidden"),
                "version v1.0.1 is installed; its trust bundle could not be read",
            ),
            "note] Substrate",
            0,
            &[],
        ),
        (
            (
                "an unknown class",
                Box::new(|_| {}),
                "there is no StorageClass slow: the cluster has fast-ssd, standard",
            ),
            "FAIL] Storage",
            1,
            &["--storage-class", "slow"],
        ),
        (
            (
                "unreadable classes",
                fail("classes", "storageclasses is forbidden"),
                "whether one is the default is not known",
            ),
            "warn] Storage",
            3,
            &[],
        ),
        (
            (
                "unreadable classes, one chosen",
                fail("classes", "storageclasses is forbidden"),
                "fast-ssd is not checked",
            ),
            "note] Storage",
            0,
            &["--storage-class", "fast-ssd"],
        ),
        (
            (
                "a taken name",
                Box::new(|c: &Reads| {
                    c.set_decks("sets", &[&statefulset("team-a", "team-deck", ID)]);
                }),
                "already has a deck named team-deck (id k7m2q4xa)",
            ),
            "FAIL] Name",
            1,
            &[],
        ),
        (
            (
                "a prepared name, beside another deck",
                Box::new(|c: &Reads| {
                    c.set_decks("sets", &[&statefulset("team-a", "web", "aaaabbbb")]);
                    c.set("ids", "k7m2q4xa\n");
                }),
                "prepare already ran for team-deck (id k7m2q4xa) in namespace team-a; run again, it keeps that id and its keys. Also there: web (id aaaabbbb)",
            ),
            "ok  ] Name",
            0,
            &[],
        ),
        (
            (
                "no WorkerPools",
                fail("pools", "workerpools.ate.dev is forbidden"),
                "no suggestion",
            ),
            "note] Agent size",
            0,
            &[],
        ),
    ];
    for ((what, change, says), starts, code, extra) in cases {
        let cluster = Reads::new();
        change(&cluster);
        let out = cluster.cluster_deck("check", extra);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(code), "{what}: {said}");
        let its = said
            .lines()
            .find(|line| line.starts_with(&format!("[{starts}: ")))
            .unwrap_or_else(|| panic!("{what}: no [{starts} in:\n{said}"));
        assert!(its.contains(says), "{what}: {its}");
        let marks = said.lines().filter(|line| line.starts_with('[')).count();
        assert_eq!(marks, 6, "{what}: six lines:\n{said}");
    }
    let cluster = Reads::with_deck();
    let said = text(&cluster.cluster_deck("check", &[]));
    assert!(
        said.contains(
            "dot-agent-deck remote add team-deck --kubernetes --context kind-dev --namespace team-a"
        ),
        "{said}"
    );
}

/// Scenario: Run `cluster-deck check` and `prepare` with `--allow-unknown-substrate-version` against a Substrate with no version, one of an unsupported major, one of an unsupported major whose trust bundle may not be read, and none at all. Only the one with no version is accepted: check then exits 0. Prepare without the flag refuses it too, and each refusal comes before anything is written, with no values file left.
#[spec("substrate/install/019")]
#[test]
fn install_019_only_a_version_that_cannot_be_read_is_accepted() {
    const ACCEPT: &str = "--allow-unknown-substrate-version";
    let source_build = "localhost:5001/ateapi@sha256:01\n";
    let prepare = |cluster: &Reads, extra: &[&str]| {
        let values = cluster.root.join("deck.yaml");
        let mut args = vec![
            "--cpu",
            "2",
            "--memory",
            "8Gi",
            "--values-file",
            values.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        let out = cluster.cluster_deck("prepare", &args);
        assert!(!values.exists(), "no values file");
        out
    };

    let cluster = Reads::new();
    cluster.set("images", source_build);
    let out = cluster.cluster_deck("check", &[ACCEPT]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(
        line(&said, "note", "Substrate").contains("Accepted with"),
        "{said}"
    );
    let out = prepare(&cluster, &[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains(ACCEPT) && said.contains("Nothing was created."),
        "{said}"
    );

    let unsupported = "ghcr.io/agent-substrate/ateapi:v2.0.0\n";
    for (what, name, content, refused, says) in [
        (
            "unsupported",
            "images",
            unsupported,
            false,
            "Substrate v2.0.0",
        ),
        (
            "no bundle read",
            "images",
            unsupported,
            true,
            "Substrate v2.0.0",
        ),
        ("missing", "bundles", "", false, "not installed"),
    ] {
        let cluster = Reads::new();
        cluster.set(name, content);
        if refused {
            cluster.fail("bundles", "clustertrustbundles is forbidden");
        }
        let checked = cluster.cluster_deck("check", &[ACCEPT]);
        let prepared = prepare(&cluster, &[ACCEPT]);
        for out in [checked, prepared] {
            let said = text(&out);
            assert_eq!(out.status.code(), Some(1), "{what}: {said}");
            assert!(said.contains(says), "{what}: {said}");
        }
        only_read(&cluster);
    }
}

/// Scenario: Run `cluster-deck verify` on a deck whose objects are the chart's, once installed by Helm and once applied by a GitOps tool that left its own marks on the StatefulSet. Both times every line passes, the command exits 0, no Secret's data is asked for, and kubectl is only ever asked to read.
#[spec("substrate/install/020")]
#[test]
fn install_020_verify_passes_the_charts_objects_however_they_were_applied() {
    for gitops in [false, true] {
        let cluster = Reads::with_deck();
        if gitops {
            cluster.change("set", |set| {
                set["metadata"]["annotations"] = json!({
                    "argocd.argoproj.io/tracking-id": "decks:apps/StatefulSet:team-a/deck",
                    "kubectl.kubernetes.io/last-applied-configuration": "{}",
                });
            });
        }
        let out = cluster.cluster_deck("verify", &[]);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(0), "{said}");
        assert!(said.lines().all(|l| l.starts_with("[ok  ] ")), "{said}");
        assert!(line(&said, "ok  ", "Pod").contains("is running"), "{said}");
        only_read(&cluster);
        let about_secrets: Vec<String> = cluster
            .calls()
            .into_iter()
            .filter(|call| call.contains("link-server"))
            .collect();
        assert!(!about_secrets.is_empty());
        for call in about_secrets {
            assert!(
                call.contains("go-template=")
                    && !call.contains(".data")
                    && !call.contains("{{$value}}"),
                "{call}"
            );
        }
    }
}

/// Scenario: Run `cluster-deck verify` on decks that each differ from the chart in one way: a second, init or debug container, a root user, a widened container, the node's network, a mounted token, another account, an extra or replaced volume, a widened file mode, a longer token, another trust bundle or a moved file among the mounted ones, a writable, partial or extra mount, a Service that selects the pod, an Ingress behind it, a link Secret owned by Helm, Argo CD, Flux or `kubectl apply`, and a missing Secret. Each run exits 1 and the line that checks it names what is wrong, whether the StatefulSet or only its pod has it; a StatefulSet that is wrong fails while its current pod still runs.
#[spec("substrate/install/021")]
#[test]
fn install_021_verify_fails_on_each_planted_deviation() {
    let pod = |change: fn(&mut Value)| -> Box<dyn Fn(&Reads)> {
        Box::new(move |c: &Reads| c.change("pod", change))
    };
    let set = |change: fn(&mut Value)| -> Box<dyn Fn(&Reads)> {
        Box::new(move |c: &Reads| c.change("set", change))
    };
    let mark = |fact: &'static str| -> Box<dyn Fn(&Reads)> {
        Box::new(move |c: &Reads| {
            let name = format!("dot-agent-deck-{ID}-link-client");
            c.set("secrets", &format!("{}{name} {fact}\n", secret_facts(ID)));
        })
    };
    fn push(value: &mut Value, item: Value) {
        if value.is_null() {
            *value = json!([]);
        }
        value.as_array_mut().unwrap().push(item);
    }
    let cases: Vec<(&str, Change)> = vec![
        (
            "Containers",
            (
                "an injected sidecar",
                pod(|p| push(&mut p["spec"]["containers"], json!({"name": "istio-proxy"}))),
                "the pod has a second container, istio-proxy",
            ),
        ),
        (
            "Containers",
            (
                "an init container",
                set(|s| {
                    push(
                        &mut s["spec"]["template"]["spec"]["initContainers"],
                        json!({"name": "setup"}),
                    )
                }),
                "the StatefulSet has a second container, setup",
            ),
        ),
        (
            "Containers",
            (
                "a debug container",
                pod(|p| {
                    push(
                        &mut p["spec"]["ephemeralContainers"],
                        json!({"name": "debugger-x"}),
                    )
                }),
                "debugger-x",
            ),
        ),
        (
            "Security context",
            (
                "root",
                set(|s| {
                    s["spec"]["template"]["spec"]["securityContext"]["runAsUser"] = json!(0);
                }),
                "the StatefulSet has another pod security context (runAsUser)",
            ),
        ),
        (
            "Security context",
            (
                "no pod security context",
                pod(|p| p["spec"]["securityContext"] = json!({})),
                "fsGroup, runAsGroup, runAsNonRoot, runAsUser, seccompProfile",
            ),
        ),
        (
            "Security context",
            (
                "a capability",
                pod(|p| {
                    p["spec"]["containers"][0]["securityContext"]["capabilities"]["add"] =
                        json!(["NET_ADMIN"]);
                }),
                "the pod has another container security context (capabilities)",
            ),
        ),
        (
            "Security context",
            (
                "the node's network",
                pod(|p| p["spec"]["hostNetwork"] = json!(true)),
                "the pod sets hostNetwork",
            ),
        ),
        (
            "Security context",
            (
                "a node port",
                pod(|p| {
                    p["spec"]["containers"][0]["ports"] =
                        json!([{"containerPort": 7432, "hostPort": 7432}]);
                }),
                "opens a port on its node",
            ),
        ),
        (
            "Security context",
            (
                "a mounted token",
                pod(|p| p["spec"]["automountServiceAccountToken"] = json!(true)),
                "mounts its account's Kubernetes token",
            ),
        ),
        (
            "Security context",
            (
                "another account",
                pod(|p| p["spec"]["serviceAccountName"] = json!("default")),
                "runs as another ServiceAccount",
            ),
        ),
        (
            "Mounts",
            (
                "the node's disk",
                pod(|p| {
                    push(
                        &mut p["spec"]["volumes"],
                        json!({"name": "host", "hostPath": {"path": "/"}}),
                    )
                }),
                "a volume that is not the chart's, host",
            ),
        ),
        (
            "Mounts",
            (
                "another Secret as the link",
                pod(|p| p["spec"]["volumes"][1]["secret"]["secretName"] = json!("other")),
                "the pod has another volume link than the chart's",
            ),
        ),
        (
            "Mounts",
            (
                "a Secret among the install files",
                pod(|p| {
                    push(
                        &mut p["spec"]["volumes"][0]["projected"]["sources"],
                        json!({"secret": {"name": "extra"}}),
                    )
                }),
                "another volume cluster",
            ),
        ),
        (
            "Mounts",
            (
                "writable keys",
                pod(|p| {
                    p["spec"]["containers"][0]["volumeMounts"][1]["readOnly"] = json!(false);
                }),
                "the pod mounts link at /run/dot-agent-deck/link otherwise than the chart does (readOnly)",
            ),
        ),
        (
            "Mounts",
            (
                "one file of the keys",
                pod(|p| {
                    p["spec"]["containers"][0]["volumeMounts"][1]["subPath"] = json!("tls.key");
                }),
                "the pod mounts link at /run/dot-agent-deck/link otherwise than the chart does (subPath)",
            ),
        ),
        (
            "Mounts",
            (
                "keys every user may read",
                pod(|p| p["spec"]["volumes"][1]["secret"]["defaultMode"] = json!(0o444)),
                "the pod has another volume link than the chart's (secret.defaultMode)",
            ),
        ),
        (
            "Mounts",
            (
                "tokens every user may read",
                pod(|p| p["spec"]["volumes"][0]["projected"]["defaultMode"] = json!(0o444)),
                "another volume cluster than the chart's (projected.defaultMode)",
            ),
        ),
        (
            "Mounts",
            (
                "one file every user may read",
                set(|s| {
                    s["spec"]["template"]["spec"]["volumes"][0]["projected"]["sources"][0]["configMap"]
                        ["items"][0]["mode"] = json!(0o777);
                }),
                "(projected.sources.configMap.items.mode)",
            ),
        ),
        (
            "Mounts",
            (
                "a token that lasts a year",
                pod(|p| {
                    p["spec"]["volumes"][0]["projected"]["sources"][2]["serviceAccountToken"]["expirationSeconds"] =
                        json!(31_536_000);
                }),
                "(projected.sources.serviceAccountToken.expirationSeconds)",
            ),
        ),
        (
            "Mounts",
            (
                "a certificate that lasts longer",
                pod(|p| {
                    p["spec"]["volumes"][0]["projected"]["sources"][3]["podCertificate"]["maxExpirationSeconds"] =
                        json!(7_862_400);
                }),
                "(projected.sources.podCertificate.maxExpirationSeconds)",
            ),
        ),
        (
            "Mounts",
            (
                "any trust bundle of the signer",
                pod(|p| {
                    p["spec"]["volumes"][0]["projected"]["sources"][1]["clusterTrustBundle"]["labelSelector"] =
                        json!({});
                }),
                "(projected.sources.clusterTrustBundle.labelSelector.matchLabels)",
            ),
        ),
        (
            "Mounts",
            (
                "the install file under another name, in the StatefulSet only",
                set(|s| {
                    s["spec"]["template"]["spec"]["volumes"][0]["projected"]["sources"][0]["configMap"]
                        ["items"][0]["path"] = json!("not-install.toml");
                }),
                "the StatefulSet has another volume cluster than the chart's (projected.sources.configMap.items.path)",
            ),
        ),
        (
            "Mounts",
            (
                "a larger scratch volume in memory",
                pod(|p| p["spec"]["volumes"][2]["emptyDir"] = json!({"medium": "Memory"})),
                "another volume tmp than the chart's (emptyDir.medium, emptyDir.sizeLimit)",
            ),
        ),
        (
            "Mounts",
            (
                "an extra mount",
                set(|s| {
                    push(
                        &mut s["spec"]["template"]["spec"]["containers"][0]["volumeMounts"],
                        json!({"name": "link", "mountPath": "/keys"}),
                    )
                }),
                "the StatefulSet mounts link at /keys",
            ),
        ),
        (
            "Mounts",
            (
                "a second claim",
                set(|s| {
                    push(
                        &mut s["spec"]["volumeClaimTemplates"],
                        json!({"metadata": {"name": "more"}}),
                    )
                }),
                "volume claims other than the deck's own",
            ),
        ),
        (
            "Network",
            (
                "a Service and an Ingress",
                Box::new(|c: &Reads| {
                    c.set_services(&[
                        ("other", json!({"app": "web"})),
                        ("headless", Value::Null),
                        (
                            "expose",
                            json!({"app.kubernetes.io/name": "dot-agent-deck"}),
                        ),
                    ]);
                    c.set("ingresses", &json!({"items": [
                        {"metadata": {"name": "web"}, "spec": {"defaultBackend": {"service": {"name": "other"}}}},
                        {"metadata": {"name": "public"}, "spec": {"rules": [{"http": {"paths": [{"backend": {"service": {"name": "expose"}}}]}}]}},
                    ]}).to_string());
                }),
                "a Service selects the pod: expose; an Ingress leads to it: public",
            ),
        ),
        (
            "Network",
            (
                "a Service for the pod the StatefulSet makes next",
                Box::new(|c: &Reads| {
                    c.change("set", |s| {
                        s["spec"]["template"]["metadata"]["labels"]["app"] = json!("web");
                    });
                    c.set_services(&[("web", json!({"app": "web"}))]);
                }),
                "a Service selects the pod: web",
            ),
        ),
        (
            "Network",
            (
                "a list that is not understood",
                Box::new(|c: &Reads| c.set("services", "web\tmap[app:web]\n")),
                "Services could not be read",
            ),
        ),
        (
            "Link keys",
            (
                "Helm's",
                mark("mark meta.helm.sh/release-name"),
                "link-client is managed by a tool (meta.helm.sh/release-name)",
            ),
        ),
        (
            "Link keys",
            (
                "Argo CD's",
                mark("mark argocd.argoproj.io/tracking-id"),
                "argocd.argoproj.io/tracking-id",
            ),
        ),
        (
            "Link keys",
            (
                "Flux's",
                mark("mark kustomize.toolkit.fluxcd.io/name"),
                "kustomize.toolkit.fluxcd.io/name",
            ),
        ),
        (
            "Link keys",
            (
                "kubectl apply's",
                mark("mark kubectl.kubernetes.io/last-applied-configuration"),
                "last-applied-configuration",
            ),
        ),
        (
            "Link keys",
            (
                "a sealed Secret",
                mark("owner SealedSecret"),
                "owned by a SealedSecret",
            ),
        ),
        (
            "Link keys",
            (
                "no Secrets",
                Box::new(|c: &Reads| c.set("secrets", "")),
                "link-server does not exist",
            ),
        ),
    ];
    for (title, (what, change, says)) in cases {
        let cluster = Reads::with_deck();
        change(&cluster);
        let out = cluster.cluster_deck("verify", &[]);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(1), "{what}: {said}");
        let its = line(&said, "FAIL", title);
        assert!(its.contains(says), "{what}: {its}");
        let failed = said.lines().filter(|l| l.starts_with("[FAIL]")).count();
        assert_eq!(failed, 1, "{what}: only its own line fails:\n{said}");
    }
}

/// Scenario: Run `cluster-deck verify` on a deck installed with an Anthropic key and a GitHub token, whose Secrets are there and which a Substrate owner let the deck use. Then, one at a time: a Secret is missing, a key in it is missing, the owner's step is not done, the Secrets or the owner's list may not be read, the installed list is gone, and the list is empty. Each row's line says which, with the exit code it has, and `kubectl` is asked for key names only.
#[spec("substrate/install/027")]
#[test]
fn install_027_verify_says_what_is_wrong_with_each_listed_credential() {
    let set = |name: &'static str, content: &'static str| -> Box<dyn Fn(&Reads)> {
        Box::new(move |c: &Reads| c.set(name, content))
    };
    let forbidden = |name: &'static str| -> Box<dyn Fn(&Reads)> {
        Box::new(move |c: &Reads| {
            c.fail(
                name,
                "Error from server (Forbidden): it is forbidden, s3cret-words",
            )
        })
    };
    // What is planted, how, its exit code, and what the two rows' lines, or
    // the one line of a list that has no rows, say.
    let cases: Vec<(&str, Plant, i32, &[&str])> = vec![
        (
            "nothing",
            Box::new(|_: &Reads| ()),
            0,
            &[
                "[ok  ] Credentials: anthropic (keys/anthropic/api-key) serves Claude Code, OpenCode and Pi: its Secret holds it; the deck may use it",
                "[ok  ] Credentials: git:github.com (keys/github) serves every agent's git and gh: its Secret holds it; the deck may use it",
            ],
        ),
        (
            "a missing Secret",
            set("secret-keys-anthropic", ""),
            1,
            &[
                "the Secret keys/anthropic does not exist; the deck may use it",
                "[ok  ] ",
            ],
        ),
        (
            "a missing key",
            set("secret-keys-github", "there\nbasic\npassword\n"),
            1,
            &["[ok  ] ", "the Secret keys/github has no key token;"],
        ),
        (
            "no grant",
            set("policy", "policies: []\n"),
            3,
            &[
                "[warn] Credentials: anthropic (keys/anthropic/api-key) serves Claude Code, OpenCode and Pi: its Secret holds it; the deck may not use Secrets in keys until the Substrate owner's step is done",
                "[warn] Credentials: git:github.com",
            ],
        ),
        (
            "a Secret that may not be read",
            forbidden("secret-keys-anthropic"),
            0,
            &[
                "your account may not read the Secret keys/anthropic, so it is not checked; the deck may use it",
                "[ok  ] ",
            ],
        ),
        (
            "a policy that may not be read",
            forbidden("policy"),
            0,
            &[
                "[note] Credentials: anthropic (keys/anthropic/api-key) serves Claude Code, OpenCode and Pi: its Secret holds it; whether the deck may use it is not checked",
                "[note] ",
            ],
        ),
        (
            "no installed list",
            set("install", ""),
            1,
            &[
                "the ConfigMap dot-agent-deck-k7m2q4xa-install, which holds the list, does not exist",
            ],
        ),
        (
            "an empty list",
            set("install", "[size]\ncpu = \"2\"\n"),
            0,
            &["[note] Credentials: the deck was installed with no credentials"],
        ),
    ];
    for (what, change, exit, says) in cases {
        let cluster = Reads::with_deck();
        change(&cluster);
        let out = cluster.cluster_deck("verify", &[]);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(exit), "{what}: {said}");
        let rows: Vec<&str> = said
            .lines()
            .filter(|line| line.contains("] Credentials: "))
            .collect();
        assert_eq!(rows.len(), says.len(), "{what}: {said}");
        for (row, says) in rows.iter().zip(says) {
            assert!(row.contains(says), "{what}: {row}");
        }
        if what == "no grant" {
            assert!(
                said.contains("→ A Substrate owner runs the commands dot-agent-deck cluster-deck owner-commands --context kind-dev --namespace team-a --name team-deck prints"),
                "{said}"
            );
        }
        assert!(!said.contains("s3cret-words"), "{what}: {said}");
        only_read(&cluster);
        for call in cluster.calls() {
            assert!(
                !call.contains(" get secret ")
                    || (call.contains("go-template=") && !call.contains("{{$value}}")),
                "{call}"
            );
        }
    }
}

/// Scenario: Run `cluster-deck verify` on a deck whose Substrate owner granted its credentials' namespace only for Secrets carrying certain labels. With labels that do not match, the row warns that the deck may not use it and says how to fix it; with matching labels, with a selector the check does not evaluate, and with a grant that has no selector, it passes, is noted as not checked, and passes.
#[spec("substrate/install/029")]
#[test]
fn install_029_verify_honours_the_owners_secret_selector() {
    let policy = |selector: &str| {
        format!(
            "policies:\n- atespace: dot-agent-deck-{ID}\n  allowedNamespaces: [keys]\n{selector}"
        )
    };
    let excluding = policy("  secretSelector:\n    matchLabels:\n      app: another-app\n");
    let matching = policy("  secretSelector:\n    matchLabels:\n      app: deck\n");
    let expressions = policy(
        "  secretSelector:\n    matchExpressions:\n    - {key: app, operator: In, values: [deck]}\n",
    );
    let labelled = "there\nlabel:app=deck\napi-key\n";
    let cases: [(&str, String, &str, i32, &str); 4] = [
        (
            "an excluding selector",
            excluding,
            "there\napi-key\n",
            3,
            "[warn] Credentials: anthropic (keys/anthropic/api-key) serves Claude Code, OpenCode and Pi: its Secret holds it; the deck may not use it: the Substrate owner's grant for keys takes only Secrets whose labels its secretSelector picks, and this one's do not match",
        ),
        (
            "a matching selector",
            matching,
            labelled,
            0,
            "[ok  ] Credentials: anthropic (keys/anthropic/api-key) serves Claude Code, OpenCode and Pi: its Secret holds it; the deck may use it, since it carries the labels",
        ),
        (
            "a selector not evaluated",
            expressions,
            labelled,
            0,
            "[note] Credentials: anthropic (keys/anthropic/api-key) serves Claude Code, OpenCode and Pi: its Secret holds it; whether the deck may use it is not checked: the grant for keys has a secretSelector this check does not evaluate",
        ),
        (
            "no selector",
            policy(""),
            "there\napi-key\n",
            0,
            "[ok  ] Credentials: anthropic (keys/anthropic/api-key) serves Claude Code, OpenCode and Pi: its Secret holds it; the deck may use it",
        ),
    ];
    for (what, planted, secret, exit, says) in cases {
        let cluster = Reads::with_deck();
        cluster.set("policy", &planted);
        cluster.set("secret-keys-anthropic", secret);
        // The GitHub Secret carries the same labels as the Anthropic one.
        cluster.set(
            "secret-keys-github",
            &secret.replace("api-key", "basic\ntoken"),
        );
        let out = cluster.cluster_deck("verify", &[]);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(exit), "{what}: {said}");
        let row = said
            .lines()
            .find(|line| line.contains("] Credentials: anthropic"))
            .unwrap_or_else(|| panic!("{what}: {said}"));
        assert!(row.starts_with(says) || row.contains(says), "{what}: {row}");
        if what == "an excluding selector" {
            assert!(
                said.contains("→ Give the Secret keys/anthropic the labels that the Substrate owner's secretSelector for keys asks for"),
                "{said}"
            );
        }
        only_read(&cluster);
    }
}

/// Scenario: Run `cluster-deck check` with the `--credential` options `prepare` would be given: one whose Secret is there, one whose Secret is not created yet, and then a malformed one. The first is fine, the second is a warning that says how to create it, and the malformed one is refused before any kubectl runs, in the words `prepare` uses.
#[spec("substrate/install/028")]
#[test]
fn install_028_check_looks_at_the_credentials_prepare_would_list() {
    let cluster = Reads::new();
    cluster.set("secret-keys-openai", "there\napi-key\n");
    let out = cluster.cluster_deck(
        "check",
        &[
            "--credential",
            "openai=keys/openai/api-key",
            "--credential",
            "git:gitlab.example.com=keys/gitlab",
        ],
    );
    let said = text(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(
        line(&said, "ok  ", "Credentials").ends_with(
            "openai (keys/openai/api-key) serves Codex, OpenCode and Pi: its Secret holds it"
        ),
        "{said}"
    );
    assert!(
        line(&said, "warn", "Credentials").contains("the Secret keys/gitlab does not exist"),
        "{said}"
    );
    assert!(
        said.contains("Create it with kubectl --") && said.contains(" create secret, as "),
        "{said}"
    );
    only_read(&cluster);

    let cluster = Reads::new();
    let refused = |command: &str, extra: &[&str]| {
        let args = [&["--credential", "openai"][..], extra].concat();
        let out = cluster.cluster_deck(command, &args);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        text(&out)
    };
    let said = refused("check", &[]);
    assert!(
        said.contains("--credential: credential 1: give it as FOR=REF"),
        "{said}"
    );
    assert_eq!(
        said,
        refused(
            "prepare",
            &[
                "--cpu",
                "2",
                "--memory",
                "8Gi",
                "--values-file",
                "deck.yaml"
            ]
        )
    );
    assert!(cluster.calls().is_empty());
}

/// Scenario: Run `cluster-deck verify` where the deck's pod is missing, cannot pull its image, fits no node, or stopped because its saved state was written by a newer DOT Deck, and where no deck of that name is installed. Each run exits 1 and says the pod's own reason; the stopped deck's last words are shown, escaped, with their end kept and marked as text from outside the deck.
#[spec("substrate/install/022")]
#[test]
fn install_022_verify_says_why_the_pod_does_not_run() {
    let stopped = |p: &mut Value, state: Value| {
        p["status"]["containerStatuses"][0] = json!({
            "name": "deck", "ready": false, "restartCount": 4, "state": state["state"],
            "lastState": state["lastState"],
        });
    };
    let newer = format!(
        "{}\u{1b}[2J /var/lib/dot-agent-deck was written by a newer DOT Deck",
        "an earlier log line. ".repeat(60)
    );
    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "image",
            json!({"state": {"waiting": {"reason": "ImagePullBackOff", "message": "Back-off pulling image"}}, "lastState": {}}),
            "[UNTRUSTED-SUBSTRATE-TEXT: ImagePullBackOff :END-UNTRUSTED-SUBSTRATE-TEXT]; [UNTRUSTED-SUBSTRATE-TEXT: Back-off pulling image :END-UNTRUSTED-SUBSTRATE-TEXT]",
        ),
        (
            "newer state",
            json!({"state": {"waiting": {"reason": "CrashLoopBackOff"}},
                   "lastState": {"terminated": {"exitCode": 1, "reason": "Error", "message": newer}}}),
            "\\u{1b}[2J /var/lib/dot-agent-deck was written by a newer DOT Deck :END-UNTRUSTED-SUBSTRATE-TEXT]",
        ),
        (
            "after its log",
            json!({"state": {"waiting": {"reason": "CrashLoopBackOff"}},
                   "lastState": {"terminated": {"exitCode": 1, "reason": "Error", "message":
                "2026-12-29T20:29:45.172189Z  INFO dot_agent_deck: starting\n2026-12-29T20:29:45.172738Z  WARN dot_agent_deck: slow\nIts state is a newer DOT Deck's\n"}}}),
            "it last ended with code 1: [UNTRUSTED-SUBSTRATE-TEXT: Its state is a newer DOT Deck's :END-UNTRUSTED-SUBSTRATE-TEXT]",
        ),
    ];
    for (what, state, says) in cases {
        let cluster = Reads::with_deck();
        cluster.change("pod", |p| stopped(p, state));
        let out = cluster.cluster_deck("verify", &[]);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(1), "{what}: {said}");
        let its = line(&said, "FAIL", "Pod");
        assert!(its.contains(says), "{what}: {its}");
        assert!(its.len() < 700, "{what}: the message is cut: {its}");
    }

    let cluster = Reads::with_deck();
    cluster.change("pod", |p| {
        p["status"] = json!({"phase": "Pending", "conditions": [
            {"type": "PodScheduled", "status": "False", "message": "0/3 nodes are available"}]});
    });
    let said = text(&cluster.cluster_deck("verify", &[]));
    assert!(
        line(&said, "FAIL", "Pod").contains("0/3 nodes are available"),
        "{said}"
    );

    let cluster = Reads::with_deck();
    cluster.set("pod", "");
    let said = text(&cluster.cluster_deck("verify", &[]));
    assert!(
        line(&said, "FAIL", "Pod").contains("dot-agent-deck-k7m2q4xa-0 does not exist"),
        "{said}"
    );

    let cluster = Reads::new();
    let out = cluster.cluster_deck("verify", &[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        line(&said, "FAIL", "Deck").contains("no deck named team-deck is installed"),
        "{said}"
    );
}

/// Scenario: Type a made-up token of each kind the deck knows into every field of `cluster-deck check`, `cluster-deck verify` and `remote list --discover` in turn, then leave each in a stopped deck's last words, next to a quote, a full stop, a bracket or an equals sign, and in a refused read of the link's Secrets. A typed token is refused before any kubectl runs, and no token is printed or left in a file the command wrote.
#[spec("substrate/install/023")]
#[test]
fn install_023_a_credential_is_never_repeated_by_the_reading_commands() {
    let clean = |cluster: &Reads, said: &str, token: &str, what: &str| {
        assert!(
            !said.contains(token),
            "{what} printed a token: {}",
            said.len()
        );
        for entry in walk(&cluster.root) {
            if !entry.starts_with(cluster.root.join("cluster")) {
                let content = std::fs::read(&entry).unwrap();
                assert!(
                    !String::from_utf8_lossy(&content).contains(token),
                    "{what} left a token in {}",
                    entry.display()
                );
            }
        }
    };
    for token in tokens() {
        let path = format!("/home/me/{token}/config");
        let flags = [
            ("--context", token.as_str()),
            ("--namespace", token.as_str()),
            ("--name", token.as_str()),
            ("--kubeconfig", path.as_str()),
            ("--storage-class", token.as_str()),
            ("--credential", token.as_str()),
        ];
        for command in ["check", "verify"] {
            for (flag, value) in flags {
                if command == "verify" && ["--storage-class", "--credential"].contains(&flag) {
                    continue;
                }
                let mut args = vec!["cluster-deck", command];
                for (name, usual) in [
                    ("--context", "kind-dev"),
                    ("--namespace", "team-a"),
                    ("--name", "team-deck"),
                ] {
                    args.extend([name, if name == flag { value } else { usual }]);
                }
                if !args.contains(&flag) {
                    args.extend([flag, value]);
                }
                let cluster = Reads::with_deck();
                let out = cluster.cli(&args);
                let said = text(&out);
                let what = format!("{command} {flag}");
                assert_eq!(out.status.code(), Some(1), "{what}");
                assert!(said.contains(flag), "{what}");
                assert!(cluster.calls().is_empty(), "{what}: kubectl ran");
                clean(&cluster, &said, &token, &what);
            }
        }
        for args in [
            vec!["remote", "list", "--discover", "--context", &token],
            vec![
                "remote",
                "list",
                "--discover",
                "--context",
                "kind-dev",
                "--kubeconfig",
                &path,
            ],
        ] {
            let cluster = Reads::with_deck();
            let out = cluster.cli(&args);
            assert_eq!(out.status.code(), Some(1));
            assert!(cluster.calls().is_empty(), "kubectl ran");
            clean(&cluster, &text(&out), &token, "discover");
        }

        for said in [
            format!("refused \"{token}\", stopping"),
            format!("the server refused {token}."),
            format!("refused ({token}): stopping"),
            format!("token={token}"),
        ] {
            let cluster = Reads::with_deck();
            cluster.change("pod", |p| {
                p["status"]["containerStatuses"][0] = json!({
                    "name": "deck", "ready": false,
                    "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                    "lastState": {"terminated": {"exitCode": 1, "message": said}},
                });
            });
            cluster.fail("secrets", &format!("the server quoted {token}"));
            cluster.fail("secret-keys-github", &format!("the server quoted {token}"));
            cluster.fail("install", &format!("the server quoted {token}"));
            cluster.fail("services", &format!("the server quoted {token}."));
            let said = text(&cluster.cluster_deck("verify", &[]));
            assert!(line(&said, "FAIL", "Pod").contains("(hidden: it looks like a credential)"));
            assert!(
                line(&said, "FAIL", "Network").contains("(hidden: it looks like a credential)")
            );
            assert!(line(&said, "FAIL", "Link keys").contains("could not be read"));
            assert!(
                said.contains(" auth can-i get secrets --namespace ")
                    && !said.contains("kubectl auth can-i"),
                "{said}"
            );
            clean(&cluster, &said, &token, "verify");
        }
    }
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
        if entry.file_type().unwrap().is_dir() {
            found.extend(walk(&entry.path()));
        } else {
            found.push(entry.path());
        }
    }
    found
}

/// Scenario: Run `remote list --discover --context` on a cluster with two decks in one namespace, one in another and one whose labels hold a terminal escape. Every deck is listed with its namespace, id and state: the one registered on this computer by its name here, the others with the command that adds them, and the last escaped, marked as text from outside the deck and with no command. Asked through another kubeconfig whose context has the same name, the registered deck is not taken for the one found. Where only some namespaces may be listed, those are searched one by one and the rest are said; where none may be, the command says so and exits 1.
#[spec("substrate/install/024")]
#[test]
fn install_024_discover_finds_decks_whoever_installed_them() {
    let team = statefulset("team-a", "team-deck", ID);
    let mut web = statefulset("team-a", "web", "aaaabbbb");
    web["status"] = json!({});
    web["metadata"]["labels"]["app.kubernetes.io/managed-by"] = json!("argocd");
    let ops = statefulset("ops", "team-deck", "ccccdddd");
    let odd = statefulset("ops", "evil\u{1b}[2J", "eeeeffff");

    let cluster = Reads::new();
    cluster.set_decks("sets", &[&team, &web, &ops, &odd]);
    std::fs::write(
        cluster.root.join("cluster-decks.toml"),
        format!(
            "[[deck]]\nname = \"mine\"\nid = \"{ID}\"\ncontext = \"kind-dev\"\nnamespace = \"team-a\"\n"
        ),
    )
    .unwrap();
    let out = cluster.cli(&["remote", "list", "--discover", "--context", "kind-dev"]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    for needle in [
        "  team-deck  namespace team-a, id k7m2q4xa, running\n    on this computer as mine\n",
        "  web  namespace team-a, id aaaabbbb, not running\n    add it: dot-agent-deck remote add web --kubernetes --context kind-dev --namespace team-a\n",
        "  team-deck  namespace ops, id ccccdddd, running\n    add it: dot-agent-deck remote add team-deck --kubernetes --context kind-dev --namespace ops\n",
        "  [UNTRUSTED-SUBSTRATE-TEXT: evil\\u{1b}[2J :END-UNTRUSTED-SUBSTRATE-TEXT]  namespace ops, id eeeeffff, running\n    its labels are not a deck's",
    ] {
        assert!(said.contains(needle), "{needle:?} not in:\n{said}");
    }
    assert!(!said.contains('\u{1b}'));
    let discover = |kubeconfig: &str| {
        let args = ["remote", "list", "--discover", "--context", "kind-dev"];
        let out = cluster.cli(&[&args[..], &["--kubeconfig", kubeconfig]].concat());
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        text(&out)
    };
    let other = cluster.root.join("other-kubeconfig");
    assert!(!discover(other.to_str().unwrap()).contains("on this computer"));
    let usual = cluster.root.join(".kube/config");
    assert!(discover(usual.to_str().unwrap()).contains("on this computer as mine"));

    let cluster = Reads::new();
    cluster.fail(
        "sets",
        "Error from server (Forbidden): statefulsets.apps is forbidden: User \"dev\" cannot list resource \"statefulsets\" at the cluster scope",
    );
    cluster.set("namespaces", "ops\nsecret-project\nteam-a\n");
    cluster.set_decks("sets-team-a", &[&team, &web]);
    cluster.set_decks("sets-ops", &[&ops]);
    cluster.fail("sets-secret-project", "statefulsets.apps is forbidden");
    let out = cluster.cli(&["remote", "list", "--discover", "--context", "kind-dev"]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    for id in ["id k7m2q4xa", "id aaaabbbb", "id ccccdddd"] {
        assert!(said.contains(id), "{id}:\n{said}");
    }
    assert!(
        said.contains("could not be listed: namespace secret-project"),
        "{said}"
    );

    cluster.fail("namespaces", "namespaces is forbidden");
    let out = cluster.cli(&["remote", "list", "--discover", "--context", "kind-dev"]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("you may list neither"), "{said}");
}

/// Scenario: Put a `remotes.toml` that an older build wrote, with a comment of the user's, beside a registered cluster deck. List the decks, search the cluster, and remove the cluster deck. The older file's remote is listed beside the cluster deck, and the file is byte for byte as the older build left it.
#[spec("substrate/install/025")]
#[test]
fn install_025_an_older_builds_remotes_file_is_left_as_it_was() {
    let older = "# mine\n[[remotes]]\nname = \"box\"\ntype = \"ssh\"\nhost = \"dev@box.example\"\nport = 22\nversion = \"0.20.0\"\nadded_at = \"2025-01-01T00:00:00Z\"\n";
    let cluster = Reads::with_deck();
    let remotes = cluster.root.join("remotes.toml");
    std::fs::write(&remotes, older).unwrap();
    std::fs::write(
        cluster.root.join("cluster-decks.toml"),
        format!(
            "[[deck]]\nname = \"team-deck\"\nid = \"{ID}\"\ncontext = \"kind-dev\"\nnamespace = \"team-a\"\n"
        ),
    )
    .unwrap();
    let out = cluster.cli(&["remote", "list"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("box") && said.contains("team-deck"), "{said}");
    for args in [
        vec!["remote", "list", "--discover", "--context", "kind-dev"],
        vec!["remote", "remove", "team-deck"],
    ] {
        let out = cluster.cli(&args);
        assert!(out.status.success(), "{}", text(&out));
    }
    let said = text(&cluster.cli(&["remote", "list"]));
    assert!(
        said.contains("box") && !said.contains("team-deck"),
        "{said}"
    );
    assert_eq!(std::fs::read_to_string(&remotes).unwrap(), older);
}

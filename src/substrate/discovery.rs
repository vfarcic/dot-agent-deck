//! PRD #2662 M5c: what the **Set up Substrate…** guide proposes, read on the
//! daemon's machine: the kubeconfig contexts it can use ([`kube_contexts`])
//! and the addresses of Substrate's control API and router that the cluster
//! exposes ([`discover`]).
//!
//! Both answer requests a client sends only to a daemon that advertises
//! [`crate::daemon_protocol::CAP_SUBSTRATE_SETUP`]; a client without them
//! falls back to typed fields. Both are a person's: an agent caller is
//! refused by PRD #1886's gate before either reads a kubeconfig. Neither
//! writes a setting: the guide saves what the person confirms.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use yaml_rust2::YamlLoader;

use super::kube::{self, KubeClient};
use super::settings::SubstrateSettings;

/// The namespace Substrate installs into.
pub const SUBSTRATE_NAMESPACE: &str = "ate-system";
/// The `app` label of Substrate's control API pods.
pub const CONTROL_API_APP: &str = "ate-api-server";
/// The `app` label of Substrate's router pods.
pub const ROUTER_APP: &str = "atenet-router";
/// The router port the deck's daemon connects to.
pub const ROUTER_PORT_NAME: &str = "connect-tls";
/// How long discovery may take, connecting included.
pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// The contexts of the kubeconfig the guide's Cluster step reads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubeContexts {
    /// The files read, in `KUBECONFIG`'s merge order.
    pub files: Vec<String>,
    /// Every context they name, first occurrence first.
    pub contexts: Vec<String>,
    /// The merged `current-context`, when one is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Why a file could not be read, one sentence each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

/// What the cluster exposes for the guide's Addresses step. Each address is
/// a proposal: the person confirms or types another.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubstrateDiscovery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router: Option<String>,
    /// What the person should know about the proposal (nothing found, or
    /// how an address was chosen), one sentence each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// PRD #2662 M5c fix rounds 3 and 4 (A3-1, A4-1, A4-2): whether `value`, a
/// context name or an address read from a kubeconfig, a cluster or the
/// settings file, may be offered by a guide or used as a setting. This is
/// the one rule every client and the deck apply, to the value as it was
/// written, before anything trims or rewrites it. A value holding a control
/// or direction character is not offered: shown escaped it is not the value,
/// and stripped it can name another context. Nor is one with spaces at
/// either end, which saving trims into another name.
pub fn offerable(value: &str) -> bool {
    !holds_hidden_characters(value) && value.trim() == value
}

/// Whether `value` holds a control or direction character, which the deck
/// neither offers, saves nor uses ([`offerable`]).
pub fn holds_hidden_characters(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_control() || crate::untrusted_text::is_bidi_format_char(c))
}

/// What a guide says about a context it does not offer ([`offerable`]), in
/// every client's words.
pub fn context_not_offered(name: &str) -> String {
    format!(
        "The context {} is not offered: its name holds control or direction characters, or spaces at either end. Rename it in the kubeconfig to use it.",
        crate::untrusted_text::escape_control_and_bidi(name)
    )
}

/// What a guide says about an address it does not offer ([`offerable`]).
pub fn address_not_offered(key: &str, address: &str) -> String {
    format!(
        "The {key} address the cluster gave, {}, is not offered: it holds control or direction characters, or spaces at either end. Type the address.",
        crate::untrusted_text::escape_control_and_bidi(address)
    )
}

/// What every client says about a value in the settings file that holds a
/// control or direction character, or a kubeconfig, context or address with
/// spaces at either end: it is shown escaped, and the deck treats it as
/// unset ([`super::settings::resolve`]).
pub fn saved_not_offered(key: &str, value: &str) -> String {
    format!(
        "The saved {key}, {}, is not used: it holds control or direction characters, or spaces at either end. Choose or type another value.",
        crate::untrusted_text::escape_control_and_bidi(value)
    )
}

/// What a guide offers from a kubeconfig's contexts ([`KubeContexts::offer`]):
/// the only result a client reads, for its proposals and every line it shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextOffer {
    /// The files read, escaped for display.
    pub files: Vec<String>,
    /// The contexts it may propose, listing order.
    pub contexts: Vec<String>,
    /// The kubeconfig's current context, when it may be proposed.
    pub current: Option<String>,
    /// Why a file could not be read, escaped.
    pub problems: Vec<String>,
    /// One sentence for each context it does not offer, the current one
    /// included when no listed context names it ([`context_not_offered`]).
    pub not_offered: Vec<String>,
}

/// What a guide offers from the cluster's addresses ([`SubstrateDiscovery::offer`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressOffer {
    pub control_api: Option<String>,
    pub router: Option<String>,
    /// The deck's notes, escaped.
    pub notes: Vec<String>,
    /// One sentence for each address it does not offer ([`address_not_offered`]).
    pub not_offered: Vec<String>,
}

impl KubeContexts {
    /// What a guide offers from these contexts, by [`offerable`] on each name
    /// as the kubeconfig wrote it.
    pub fn offer(&self) -> ContextOffer {
        let escape = crate::untrusted_text::escape_control_and_bidi;
        let mut refused: Vec<&String> = self.contexts.iter().filter(|n| !offerable(n)).collect();
        if let Some(current) = self.current.as_ref().filter(|c| !offerable(c))
            && !refused.contains(&current)
        {
            refused.push(current);
        }
        ContextOffer {
            files: self.files.iter().map(|f| escape(f)).collect(),
            contexts: self
                .contexts
                .iter()
                .filter(|n| offerable(n))
                .cloned()
                .collect(),
            current: self.current.clone().filter(|c| offerable(c)),
            problems: self.problems.iter().map(|p| escape(p)).collect(),
            not_offered: refused
                .into_iter()
                .map(|n| context_not_offered(n))
                .collect(),
        }
    }
}

impl SubstrateDiscovery {
    /// What a guide offers from these addresses, by [`offerable`].
    pub fn offer(&self) -> AddressOffer {
        let mut offer = AddressOffer {
            notes: self
                .notes
                .iter()
                .map(|n| crate::untrusted_text::escape_control_and_bidi(n))
                .collect(),
            ..AddressOffer::default()
        };
        for (key, found, offered) in [
            ("control_api", &self.control_api, &mut offer.control_api),
            ("router", &self.router, &mut offer.router),
        ] {
            match found {
                Some(address) if offerable(address) => *offered = Some(address.clone()),
                Some(address) => offer.not_offered.push(address_not_offered(key, address)),
                None => {}
            }
        }
        offer
    }
}

/// The kubeconfig files to read: `explicit` (a path the person typed, `~/`
/// expanded against `home`), else the settings' `kubeconfig` as
/// [`super::settings::resolve`] has it, else the daemon's lookup. These are
/// the files the connection reads (PRD #2662 M5c fix round 5, R5-3, A5-2):
/// a saved kubeconfig the deck does not use is not read here either. A
/// typed path is judged as typed, by the rule a save applies, and refused
/// with its reason; empty or only spaces, it is no path.
pub fn kubeconfig_files(
    explicit: Option<&str>,
    settings: &SubstrateSettings,
    kubeconfig_env: Option<&str>,
    home: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let chosen = match explicit.filter(|v| !v.trim().is_empty()) {
        Some(typed) => {
            super::settings::validate_value("kubeconfig", typed).map_err(|why| {
                format!(
                    "the kubeconfig {} is not read: {why}",
                    crate::untrusted_text::escape_control_and_bidi(typed)
                )
            })?;
            Some(super::settings::expand_home(typed, home))
        }
        None => super::settings::resolve(settings, "", home).kubeconfig,
    };
    Ok(kube::kubeconfig_paths(
        chosen.as_deref(),
        kubeconfig_env,
        home,
    ))
}

/// The contexts the kubeconfig `files` name. Blocking: it reads them.
pub fn kube_contexts(files: &[PathBuf]) -> KubeContexts {
    let mut out = KubeContexts {
        files: files.iter().map(|p| p.display().to_string()).collect(),
        ..KubeContexts::default()
    };
    let several = files.len() > 1;
    for path in files {
        let bytes = match kube::read_regular_file(path, kube::MAX_KUBECONFIG_BYTES) {
            Ok(bytes) => bytes,
            // kubectl skips a missing file in a merged KUBECONFIG.
            Err(e) if several && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                out.problems
                    .push(format!("{} could not be read: {e}", path.display()));
                continue;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let (contexts, current) = match contexts_in(&text) {
            Ok(found) => found,
            Err(why) => {
                out.problems.push(format!("{}: {why}", path.display()));
                continue;
            }
        };
        if out.current.is_none() {
            out.current = current;
        }
        for name in contexts {
            if !out.contexts.contains(&name) {
                out.contexts.push(name);
            }
        }
    }
    out
}

/// The context names and the `current-context` of one kubeconfig's `text`.
pub fn contexts_in(text: &str) -> Result<(Vec<String>, Option<String>), String> {
    let docs = YamlLoader::load_from_str(text).map_err(|_| "it is not valid YAML".to_string())?;
    let Some(doc) = docs.first() else {
        return Ok((Vec::new(), None));
    };
    let contexts = doc["contexts"]
        .as_vec()
        .map(|list| {
            list.iter()
                .filter_map(|c| c["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    // As written (fix round 4, A4-1): kubectl selects this exact name, so
    // nothing trims it before [`offerable`] judges it.
    let current = doc["current-context"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((contexts, current))
}

/// The addresses `services` (a `ServiceList` of [`SUBSTRATE_NAMESPACE`]) and
/// `nodes` (a `NodeList`) propose. A `LoadBalancer` Service's address wins
/// over a `NodePort` one; a `NodePort` is reached at the first node's
/// `InternalIP`.
pub fn propose(services: &serde_json::Value, nodes: &serde_json::Value) -> SubstrateDiscovery {
    let node_ip = nodes["items"].as_array().and_then(|items| {
        items.iter().find_map(|node| {
            node["status"]["addresses"]
                .as_array()?
                .iter()
                .find_map(|a| {
                    (a["type"] == "InternalIP")
                        .then(|| a["address"].as_str().map(str::to_string))
                        .flatten()
                })
        })
    });
    let mut out = SubstrateDiscovery::default();
    let items = services["items"].as_array().cloned().unwrap_or_default();
    for (app, port_name) in [
        (CONTROL_API_APP, None),
        (ROUTER_APP, Some(ROUTER_PORT_NAME)),
    ] {
        let mut best: Option<(u8, String)> = None;
        for svc in &items {
            if svc["spec"]["selector"]["app"] != app {
                continue;
            }
            let Some(port) = pick_port(svc, port_name) else {
                continue;
            };
            let candidate = match svc["spec"]["type"].as_str() {
                Some("LoadBalancer") => {
                    let ingress = &svc["status"]["loadBalancer"]["ingress"][0];
                    ingress["ip"]
                        .as_str()
                        .or_else(|| ingress["hostname"].as_str())
                        .and_then(|host| port["port"].as_u64().map(|p| (2, join(host, p))))
                }
                Some("NodePort") => node_ip
                    .as_deref()
                    .and_then(|ip| port["nodePort"].as_u64().map(|p| (1, join(ip, p)))),
                _ => None,
            };
            if let Some(candidate) = candidate
                && best.as_ref().is_none_or(|(rank, _)| candidate.0 > *rank)
            {
                best = Some(candidate);
            }
        }
        let found = best.map(|(_, address)| address);
        if app == CONTROL_API_APP {
            out.control_api = found;
        } else {
            out.router = found;
        }
    }
    if out.control_api.is_none() || out.router.is_none() {
        out.notes.push(format!(
            "The cluster exposes {} outside it through no NodePort or LoadBalancer Service in {SUBSTRATE_NAMESPACE}; type the address the deck's machine reaches it at.",
            match (out.control_api.is_none(), out.router.is_none()) {
                (true, true) => "neither the control API nor the router",
                (true, false) => "no control API",
                _ => "no router",
            }
        ));
    }
    out
}

/// The port of `svc` named `name`, or its first port when `name` is `None`.
fn pick_port<'a>(svc: &'a serde_json::Value, name: Option<&str>) -> Option<&'a serde_json::Value> {
    let ports = svc["spec"]["ports"].as_array()?;
    match name {
        None => ports.first(),
        Some(name) => ports
            .iter()
            .find(|p| p["name"] == name || p["targetPort"] == name),
    }
}

/// `host:port`, with an IPv6 host in brackets.
fn join(host: &str, port: u64) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// PRD #2662 M5c fix round 1 (A3): [`kube_contexts`] for the daemon: the
/// settings file and the kubeconfig files are read in the connection
/// check's bounded credential-file slots ([`super::check::FILE_WORKERS`],
/// waited for at most [`super::check::FILE_TIMEOUT`]), so a stalled
/// filesystem holds a slot rather than a fresh blocking thread per request.
pub async fn list_contexts(
    explicit: Option<String>,
    settings_path: PathBuf,
    env: &super::check::CheckEnv,
) -> Result<KubeContexts, String> {
    let (kubeconfig_env, home) = (env.kubeconfig_env.clone(), env.home.clone());
    super::check::off_runtime(move || {
        let settings = super::settings::load_from(&settings_path).unwrap_or_default();
        kubeconfig_files(
            explicit.as_deref(),
            &settings,
            kubeconfig_env.as_deref(),
            home.as_deref(),
        )
        .map(|files| kube_contexts(&files))
    })
    .await
    .map_err(|stalled| stalled.reason("the kubeconfig"))?
}

/// PRD #2662 M5c fix round 1 (A3): [`discover`] for the daemon, reading the
/// settings at `settings_path` in the bounded credential-file slots, with
/// [`DISCOVERY_TIMEOUT`] covering that read as well. An error is a settings
/// file that could not be read; every other failure is a note.
pub async fn discover_deck(
    settings_path: PathBuf,
    env: &super::check::CheckEnv,
) -> Result<SubstrateDiscovery, String> {
    let work = async {
        let settings =
            super::check::off_runtime(move || super::settings::load_from(&settings_path))
                .await
                .map_err(|stalled| stalled.reason("the Substrate settings"))??;
        Ok(discover_unbounded(&settings, env).await)
    };
    match tokio::time::timeout(DISCOVERY_TIMEOUT, work).await {
        Ok(found) => found,
        Err(_) => Ok(timed_out()),
    }
}

fn failed(why: String) -> SubstrateDiscovery {
    SubstrateDiscovery {
        notes: vec![format!(
            "The deck could not look in the cluster: {why}. Type the addresses instead."
        )],
        ..SubstrateDiscovery::default()
    }
}

fn timed_out() -> SubstrateDiscovery {
    failed(format!(
        "looking did not finish within {}s",
        DISCOVERY_TIMEOUT.as_secs()
    ))
}

/// Ask the cluster the settings name for Substrate's addresses, within
/// [`DISCOVERY_TIMEOUT`] from the start, the kubeconfig's reading included.
/// Never an error: a failure is a note, and the guide falls back to typed
/// fields.
pub async fn discover(
    settings: &SubstrateSettings,
    env: &super::check::CheckEnv,
) -> SubstrateDiscovery {
    tokio::time::timeout(DISCOVERY_TIMEOUT, discover_unbounded(settings, env))
        .await
        .unwrap_or_else(|_| timed_out())
}

async fn discover_unbounded(
    settings: &SubstrateSettings,
    env: &super::check::CheckEnv,
) -> SubstrateDiscovery {
    let resolved = super::settings::resolve(settings, "", env.home.as_deref());
    let paths = kube::kubeconfig_paths(
        resolved.kubeconfig.as_deref(),
        env.kubeconfig_env.as_deref(),
        env.home.as_deref(),
    );
    let context = resolved.context.clone();
    // The kubeconfig and the CA, token and certificate files it names are
    // read in the check's bounded slots.
    let cfg =
        match super::check::off_runtime(move || kube::load_kubeconfigs(&paths, context.as_deref()))
            .await
        {
            Ok(Ok(cfg)) => cfg,
            Ok(Err(e)) => return failed(e.to_string()),
            Err(stalled) => return failed(stalled.reason("the kubeconfig")),
        };
    let lookup = async {
        let kube = KubeClient::connect(&cfg).await?;
        let services = kube
            .get(
                &format!("/api/v1/namespaces/{SUBSTRATE_NAMESPACE}/services"),
                "listing Substrate's Services",
            )
            .await?;
        // A person without node read rights still gets LoadBalancer
        // addresses.
        let nodes = kube
            .get("/api/v1/nodes", "listing the cluster's nodes")
            .await
            .unwrap_or_default();
        Ok::<_, kube::KubeError>(propose(&services, &nodes))
    };
    match lookup.await {
        Ok(found) => found,
        Err(e) => failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// PRD #2662 M5c fix round 1 (A3): with every credential-file slot held
    /// by reads that have not ended, listing the contexts and looking up
    /// the addresses wait at most the slots' limit and say why, rather than
    /// starting more blocking reads.
    #[tokio::test(start_paused = true)]
    async fn lookups_wait_in_the_bounded_credential_file_slots() {
        let held = super::super::check::file_workers()
            .clone()
            .acquire_many_owned(super::super::check::FILE_WORKERS as u32)
            .await
            .unwrap();
        let env = super::super::check::CheckEnv::default();
        let path = PathBuf::from("/nonexistent/substrate.toml");
        let listed = list_contexts(None, path.clone(), &env).await;
        assert!(
            listed
                .as_ref()
                .is_err_and(|why| why.contains("could not start within")),
            "{listed:?}"
        );
        let found = discover_deck(path, &env).await;
        assert!(
            found
                .as_ref()
                .is_err_and(|why| why.contains("could not start within")),
            "{found:?}"
        );
        drop(held);
    }

    #[test]
    fn contexts_are_listed_with_the_current_one() {
        let (names, current) = contexts_in(
            "apiVersion: v1\ncurrent-context: b\ncontexts:\n- name: a\n  context: {cluster: x}\n- name: b\n  context: {cluster: y}\n",
        )
        .unwrap();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(current.as_deref(), Some("b"));
        assert!(contexts_in(": : :\n\t-").is_err());
    }

    #[test]
    fn merged_files_skip_a_missing_one_and_keep_the_first_current_context() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        std::fs::write(&one, "current-context: a\ncontexts:\n- name: a\n").unwrap();
        std::fs::write(
            &two,
            "current-context: b\ncontexts:\n- name: b\n- name: a\n",
        )
        .unwrap();
        let found = kube_contexts(&[one.clone(), dir.path().join("missing"), two]);
        assert_eq!(found.contexts, ["a", "b"]);
        assert_eq!(found.current.as_deref(), Some("a"));
        assert!(found.problems.is_empty(), "{found:?}");
        let alone = kube_contexts(&[dir.path().join("missing")]);
        assert_eq!(alone.problems.len(), 1, "{alone:?}");
    }

    #[test]
    fn a_typed_kubeconfig_wins_over_the_saved_one() {
        let mut settings = SubstrateSettings::default();
        settings.apply("kubeconfig", "/saved/config").unwrap();
        let home = Path::new("/home/me");
        assert_eq!(
            kubeconfig_files(Some("~/typed"), &settings, None, Some(home)).unwrap(),
            [PathBuf::from("/home/me/typed")]
        );
        assert_eq!(
            kubeconfig_files(None, &settings, None, Some(home)).unwrap(),
            [PathBuf::from("/saved/config")]
        );
        assert_eq!(
            kubeconfig_files(None, &SubstrateSettings::default(), None, Some(home)).unwrap(),
            [PathBuf::from("/home/me/.kube/config")]
        );
    }

    /// PRD #2662 M5c fix round 5 (R5-3, A5-2): the contexts are listed from
    /// the files the connection reads. A saved kubeconfig the deck does not
    /// use (a hand edit with a direction character, or spaces at either end)
    /// is not read for the listing either: the daemon's own lookup is. A
    /// typed path is judged as typed and refused with its reason, never
    /// trimmed into another path.
    #[test]
    fn the_contexts_are_listed_from_the_kubeconfig_the_connection_uses() {
        let home = Path::new("/home/me");
        for saved in ["/saved/con\u{202e}fig", " /saved/config", "/saved/config\n"] {
            let settings = super::super::settings::parse(&format!(
                "kubeconfig = {}\n",
                toml::Value::String(saved.into())
            ))
            .unwrap();
            assert_eq!(
                super::super::settings::resolve(&settings, "", Some(home)).kubeconfig,
                None,
                "{saved:?}"
            );
            assert_eq!(
                kubeconfig_files(None, &settings, None, Some(home)).unwrap(),
                [PathBuf::from("/home/me/.kube/config")],
                "{saved:?}"
            );
        }
        let none = SubstrateSettings::default();
        for typed in [" /typed/config", "/typed/config ", "/typed/con\u{202e}fig"] {
            let refused = kubeconfig_files(Some(typed), &none, None, Some(home)).unwrap_err();
            assert!(refused.starts_with("the kubeconfig "), "{refused}");
            assert!(!refused.contains('\u{202e}'), "{refused}");
        }
        assert_eq!(
            kubeconfig_files(Some("  "), &none, None, Some(home)).unwrap(),
            [PathBuf::from("/home/me/.kube/config")]
        );
    }

    #[test]
    fn node_ports_and_load_balancers_propose_addresses() {
        let services = json!({"items": [
            {"spec": {"type": "ClusterIP", "selector": {"app": "ate-api-server"},
                      "ports": [{"port": 443}]}},
            {"spec": {"type": "NodePort", "selector": {"app": "ate-api-server"},
                      "ports": [{"name": "grpc", "port": 443, "nodePort": 30443}]}},
            {"spec": {"type": "NodePort", "selector": {"app": "atenet-router"},
                      "ports": [{"name": "connect-tls", "port": 8444, "targetPort": "connect-tls", "nodePort": 30844}]}},
        ]});
        let nodes = json!({"items": [{"status": {"addresses": [
            {"type": "Hostname", "address": "node"},
            {"type": "InternalIP", "address": "172.18.0.2"}]}}]});
        let found = propose(&services, &nodes);
        assert_eq!(found.control_api.as_deref(), Some("172.18.0.2:30443"));
        assert_eq!(found.router.as_deref(), Some("172.18.0.2:30844"));
        assert!(found.notes.is_empty());

        let services = json!({"items": [
            {"spec": {"type": "LoadBalancer", "selector": {"app": "atenet-router"},
                      "ports": [{"name": "connect-tls", "port": 8444, "nodePort": 31000}]},
             "status": {"loadBalancer": {"ingress": [{"ip": "fd00::5"}]}}},
            {"spec": {"type": "NodePort", "selector": {"app": "atenet-router"},
                      "ports": [{"name": "connect-tls", "port": 8444, "nodePort": 30844}]}},
        ]});
        let found = propose(&services, &nodes);
        assert_eq!(found.router.as_deref(), Some("[fd00::5]:8444"));
        assert_eq!(found.control_api, None);
        assert!(found.notes[0].contains("no control API"), "{found:?}");
    }
}

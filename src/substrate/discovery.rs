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
    /// PRD #2662 MD1 fix round 4 (audit A4-1): how many names, among the
    /// contexts and the `current-context`, were left out because the deck
    /// could not use them ([`context_usable`]). Only the count, never the
    /// names: an older client reads it as absent.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub withheld: usize,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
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
/// either end, which the deck refuses to save (fix round 5), so it would
/// stand for a value the person cannot choose; nor an empty one, which names
/// nothing (fix round 6, A6-4).
pub fn offerable(value: &str) -> bool {
    !value.is_empty() && !holds_hidden_characters(value) && value.trim() == value
}

/// Whether `value` holds a control or direction character, which the deck
/// neither offers, saves nor uses ([`offerable`]).
pub fn holds_hidden_characters(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_control() || crate::untrusted_text::is_bidi_format_char(c))
}

/// PRD #2662 MD1 fix round 4 (audit A4-1): whether a context name read from
/// a kubeconfig may be offered, proposed, sent to a client or used: it is
/// [`offerable`] and the deck would save it as the `context` setting
/// ([`super::settings::validate_value`]), so a name that looks like a
/// credential is neither shown nor used, as a setting's value would not be.
pub fn context_usable(name: &str) -> bool {
    offerable(name) && super::settings::validate_value("context", name).is_ok()
}

/// What a guide says about the `count` contexts it does not offer
/// ([`context_usable`]), in every client's words. It names how many, never
/// which (MD1 fix round 4, audit A4-1).
pub fn contexts_not_offered(count: usize) -> String {
    if count == 1 {
        "1 context in the kubeconfig cannot be used and is not shown: its name holds control or direction characters, has spaces at either end, or looks like a credential. Rename it in the kubeconfig to use it.".to_string()
    } else {
        format!(
            "{count} contexts in the kubeconfig cannot be used and are not shown: their names hold control or direction characters, have spaces at either end, or look like a credential. Rename them in the kubeconfig to use them."
        )
    }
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
    /// One sentence saying how many contexts it does not offer, the current
    /// one included when no listed context names it
    /// ([`contexts_not_offered`]); empty when it offers every one.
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
    /// These contexts as the daemon answers them (MD1 fix round 4, audit
    /// A4-1): each name [`context_usable`] refuses, among the contexts and
    /// the `current-context`, is left out and only counted in `withheld`, so
    /// no reply carries one.
    pub fn without_unusable(mut self) -> Self {
        let before = self.contexts.len();
        let current_listed = self
            .current
            .as_ref()
            .is_some_and(|current| self.contexts.contains(current));
        self.contexts.retain(|name| context_usable(name));
        self.withheld += before - self.contexts.len();
        if let Some(current) = self.current.take() {
            if !context_usable(&current) {
                if !current_listed {
                    self.withheld += 1;
                }
            } else if self.contexts.contains(&current) {
                self.current = Some(current);
            }
            // A usable `current-context` that no file defines is not
            // proposed either (review finding r4927408291): saving it is
            // refused ([`context_offered_by`]), so the guide proposes
            // nothing and the person chooses one of the listed contexts.
        }
        self
    }

    /// What a guide offers from these contexts, by [`context_usable`] on
    /// each name as the kubeconfig wrote it, so a reply from a daemon that
    /// sent every name is offered the same way.
    pub fn offer(&self) -> ContextOffer {
        let escape = crate::untrusted_text::escape_control_and_bidi;
        let scrubbed = self.clone().without_unusable();
        ContextOffer {
            files: self.files.iter().map(|f| escape(f)).collect(),
            contexts: scrubbed.contexts,
            current: scrubbed.current,
            problems: self.problems.iter().map(|p| escape(p)).collect(),
            not_offered: (scrubbed.withheld > 0)
                .then(|| contexts_not_offered(scrubbed.withheld))
                .into_iter()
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

/// PRD #2662 M5c fix round 6 (R6-1, R6-2, R6-4, A6-2): the kubeconfig
/// setting `typed` would leave in effect once saved, judged as typed by the
/// rule a save applies ([`super::settings::SubstrateSettings::apply`]): a
/// control or direction character refuses it first, then an empty value or
/// one of only spaces clears the setting (`None`: the daemon's own lookup,
/// `KUBECONFIG` or `~/.kube/config`), and anything else is the path, refused
/// with spaces at either end. Nothing here trims it, and the refusal never
/// repeats it (MD1 fix round 3, review R3-L1): the person's field shows what
/// they typed.
pub fn typed_kubeconfig(typed: &str) -> Result<Option<&str>, String> {
    let refused = |why: String| format!("the kubeconfig is not read: {why}");
    super::settings::hidden_characters_refused(typed).map_err(refused)?;
    if typed.trim().is_empty() {
        return Ok(None);
    }
    super::settings::validate_value("kubeconfig", typed).map_err(refused)?;
    Ok(Some(typed))
}

/// The kubeconfig a guide's Cluster step leaves in effect: `explicit`, the
/// field as the person typed it, as [`typed_kubeconfig`] judges it (`~/`
/// expanded against `home`); with no `explicit`, the settings' `kubeconfig`
/// as [`super::settings::resolve`] has it (PRD #2662 M5c fix round 5, R5-3,
/// A5-2). `None` is the daemon's own lookup.
pub fn kubeconfig_in_effect(
    explicit: Option<&str>,
    settings: &SubstrateSettings,
    home: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    Ok(match explicit {
        Some(typed) => {
            typed_kubeconfig(typed)?.map(|path| super::settings::expand_home(path, home))
        }
        None => super::settings::resolve(settings, "", home).kubeconfig,
    })
}

/// The kubeconfig files to read for [`kubeconfig_in_effect`]: that path,
/// else the daemon's lookup. These are the files the connection reads once
/// the step is saved (fix rounds 5 and 6): a saved kubeconfig the deck does
/// not use is not read, and neither is one an emptied field is about to
/// clear (R6-2, A6-2).
pub fn kubeconfig_files(
    explicit: Option<&str>,
    settings: &SubstrateSettings,
    kubeconfig_env: Option<&str>,
    home: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let chosen = kubeconfig_in_effect(explicit, settings, home)?;
    Ok(kube::kubeconfig_paths(
        chosen.as_deref(),
        kubeconfig_env,
        home,
    ))
}

/// PRD #2662 M5c fix round 6: why `context` may not be saved with the
/// kubeconfig whose contexts are `found`, or `Ok` when that kubeconfig
/// offers it ([`KubeContexts::offer`]): a guide's kubeconfig and context are
/// one choice, and the deck refuses a context the kubeconfig being saved
/// does not offer. An empty `context` is `Ok`: it follows the kubeconfig's
/// current-context. So is any context of a kubeconfig none of whose files
/// could be read, which lists no contexts to judge it against: the
/// connection check names that kubeconfig's problem.
pub fn context_offered_by(context: &str, found: &KubeContexts) -> Result<(), String> {
    if context.trim().is_empty() || (found.contexts.is_empty() && !found.problems.is_empty()) {
        return Ok(());
    }
    let offer = found.offer();
    if offer.contexts.iter().any(|name| name == context) {
        return Ok(());
    }
    let files = if offer.files.is_empty() {
        "the kubeconfig".to_string()
    } else {
        offer.files.join(", ")
    };
    // MD1 fix round 4 (R4-1): the refusal names the setting and why, never
    // the context it refuses, which may be a credential pasted into it.
    let mut why = format!("the context is not one {files} offers");
    if !offer.contexts.is_empty() {
        why.push_str(&format!(" (it offers {})", offer.contexts.join(", ")));
    }
    for problem in &offer.problems {
        why.push_str(&format!("; {problem}"));
    }
    why.push_str(
        ". Choose one of its contexts, or leave the context empty for its current-context.",
    );
    Err(why)
}

/// The contexts the kubeconfig `files` name. Blocking: it reads them.
pub fn kube_contexts(files: &[PathBuf]) -> KubeContexts {
    kube_contexts_within(files, kube::MAX_KUBECONFIG_TOTAL_BYTES)
}

/// [`kube_contexts`] reading at most `total` bytes over every file, the
/// budget the connection's own reading of a merged kubeconfig has
/// ([`kube::load_kubeconfigs`]; review finding r4927408279). A file past
/// that budget is not read, and neither is any after it: the listing says
/// so in its problems.
fn kube_contexts_within(files: &[PathBuf], total: u64) -> KubeContexts {
    let mut out = KubeContexts {
        files: files.iter().map(|p| p.display().to_string()).collect(),
        ..KubeContexts::default()
    };
    let several = files.len() > 1;
    let mut left = total;
    let mut seen = std::collections::HashSet::new();
    for path in files {
        // Each file may use what the earlier files left of the budget, and
        // never more than one file's limit.
        let max = left.min(kube::MAX_KUBECONFIG_BYTES);
        let bytes = match kube::read_regular_file(path, max) {
            Ok(bytes) => {
                left = left.saturating_sub(bytes.len() as u64);
                bytes
            }
            // kubectl skips a missing file in a merged KUBECONFIG.
            Err(e) if several && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::InvalidData
                    && max < kube::MAX_KUBECONFIG_BYTES =>
            {
                out.problems.push(format!(
                    "{} could not be read: the KUBECONFIG files together are larger than {total} bytes, the most the deck reads",
                    path.display()
                ));
                break;
            }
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
            if seen.insert(name.clone()) {
                out.contexts.push(name);
            }
        }
    }
    out.without_unusable()
}

/// The most bytes of context names a [`list_contexts`] reply carries, far
/// below what one daemon frame holds (review finding r4927408279).
pub const MAX_LISTED_CONTEXT_BYTES: usize = 1 << 20;

impl KubeContexts {
    /// These contexts as a reply carries them: the contexts in listing
    /// order while their names, JSON-encoded, fit in `budget` bytes; past
    /// that the rest are left out and a problem says so. The current
    /// context is kept only when it is among those listed. Saving a context
    /// is still judged against every context ([`cluster_pair_in_effect`]).
    pub fn capped(mut self, budget: usize) -> Self {
        let mut used = 0usize;
        let mut kept = 0usize;
        for name in &self.contexts {
            let encoded = serde_json::to_string(name).map_or(usize::MAX, |e| e.len() + 1);
            if used.saturating_add(encoded) > budget {
                break;
            }
            used += encoded;
            kept += 1;
        }
        let total = self.contexts.len();
        if kept < total {
            self.contexts.truncate(kept);
            self.problems.push(format!(
                "the kubeconfig defines {total} contexts, more than the deck lists; the first {kept} are shown"
            ));
            if self
                .current
                .as_ref()
                .is_some_and(|current| !self.contexts.contains(current))
            {
                self.current = None;
            }
        }
        self
    }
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
                .filter_map(|c| c["name"].as_str())
                // An unnamed context is no choice (fix round 6, A6-4).
                .filter(|name| !name.is_empty())
                .map(str::to_string)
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
        .map(|files| kube_contexts(&files).capped(MAX_LISTED_CONTEXT_BYTES))
    })
    .await
    .map_err(|stalled| stalled.reason("the kubeconfig"))?
}

/// PRD #2662 M5c fix round 6: the first half of
/// [`crate::daemon_protocol::AttachRequest::SetSubstrateCluster`], in the
/// connection check's bounded file slots and before anything is locked: the
/// kubeconfig the pair `kubeconfig` (absent: the saved one) and `context`
/// leaves in effect, once `context` is judged by a save's rule and by
/// [`context_offered_by`] against the contexts that kubeconfig offers. `None` is the daemon's own lookup.
pub async fn cluster_pair_in_effect(
    kubeconfig: Option<String>,
    context: String,
    settings_path: PathBuf,
    env: &super::check::CheckEnv,
) -> Result<Option<PathBuf>, String> {
    super::settings::SubstrateSettings::default().apply("context", &context)?;
    let (kubeconfig_env, home) = (env.kubeconfig_env.clone(), env.home.clone());
    super::check::off_runtime(move || {
        let saved = super::settings::load_from(&settings_path)?;
        let in_effect = kubeconfig_in_effect(kubeconfig.as_deref(), &saved, home.as_deref())?;
        if !context.trim().is_empty() {
            let files = kube::kubeconfig_paths(
                in_effect.as_deref(),
                kubeconfig_env.as_deref(),
                home.as_deref(),
            );
            context_offered_by(&context, &kube_contexts(&files))?;
        }
        Ok(in_effect)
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
    let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
    let read = super::check::off_runtime(move || super::settings::load_from(&settings_path));
    let settings = match tokio::time::timeout_at(deadline, read).await {
        Ok(read) => read.map_err(|stalled| stalled.reason("the Substrate settings"))??,
        Err(_) => return Ok(timed_out()),
    };
    Ok(discover_by(&settings, env, deadline).await)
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
    discover_by(
        settings,
        env,
        tokio::time::Instant::now() + DISCOVERY_TIMEOUT,
    )
    .await
}

/// [`discover`] by `deadline`. Reading the kubeconfig, connecting and
/// listing the Services must finish by then or nothing is proposed; the
/// nodes, which only a `NodePort` address needs, are asked for after that
/// within what is left, and a lookup that does not finish in time leaves the
/// addresses the Services already gave ([`propose_with_nodes`]).
async fn discover_by(
    settings: &SubstrateSettings,
    env: &super::check::CheckEnv,
    deadline: tokio::time::Instant,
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
    let required = async {
        let cfg = match super::check::off_runtime(move || {
            kube::load_kubeconfigs(&paths, context.as_deref())
        })
        .await
        {
            Ok(Ok(cfg)) => cfg,
            Ok(Err(e)) => return Err(e.to_string()),
            Err(stalled) => return Err(stalled.reason("the kubeconfig")),
        };
        let kube = KubeClient::connect(&cfg).await.map_err(|e| e.to_string())?;
        let services = kube
            .get(
                &format!("/api/v1/namespaces/{SUBSTRATE_NAMESPACE}/services"),
                "listing Substrate's Services",
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok((kube, services))
    };
    let (kube, services) = match tokio::time::timeout_at(deadline, required).await {
        Ok(Ok(found)) => found,
        Ok(Err(why)) => return failed(why),
        Err(_) => return timed_out(),
    };
    // A person without node read rights still gets LoadBalancer addresses.
    let nodes = async move {
        kube.get("/api/v1/nodes", "listing the cluster's nodes")
            .await
            .unwrap_or_default()
    };
    propose_with_nodes(&services, nodes, deadline).await
}

/// [`propose`] from `services`, asking `nodes` only when a `NodePort`
/// Service could give an address the Services do not, and only until
/// `deadline` (review finding r4927408306): a node lookup that does not
/// answer in time leaves the `LoadBalancer` addresses already found, with a
/// note, rather than letting the whole discovery time out.
async fn propose_with_nodes(
    services: &serde_json::Value,
    nodes: impl std::future::Future<Output = serde_json::Value>,
    deadline: tokio::time::Instant,
) -> SubstrateDiscovery {
    let without_nodes = propose(services, &serde_json::Value::Null);
    let node_port_offered = services["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|svc| svc["spec"]["type"] == "NodePort"));
    let complete = without_nodes.control_api.is_some() && without_nodes.router.is_some();
    if complete || !node_port_offered {
        return without_nodes;
    }
    match tokio::time::timeout_at(deadline, nodes).await {
        Ok(nodes) => propose(services, &nodes),
        Err(_) => {
            // The Services' note would say no NodePort exposes it, which
            // is not why nothing is proposed.
            let mut out = without_nodes;
            out.notes = vec![format!(
                "The cluster's nodes were not listed within {}s, so no address is proposed from its NodePort Services; type the address the deck's machine reaches it at.",
                DISCOVERY_TIMEOUT.as_secs()
            )];
            out
        }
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

    /// PRD #2662 M5c fix round 6 (R6-1, R6-2, R6-4, A6-2): the field as
    /// typed is judged as a save judges it. An emptied field is the setting
    /// cleared, so the daemon's own lookup, never the kubeconfig still saved;
    /// a tab or a line break is refused, never read as an empty field.
    #[test]
    fn a_typed_kubeconfig_is_what_saving_it_would_leave_in_effect() {
        let home = Path::new("/home/me");
        let saved = super::super::settings::parse("kubeconfig = \"/saved/A\"\n").unwrap();
        for cleared in ["", "  "] {
            assert_eq!(typed_kubeconfig(cleared), Ok(None), "{cleared:?}");
            assert_eq!(
                kubeconfig_files(Some(cleared), &saved, None, Some(home)).unwrap(),
                [PathBuf::from("/home/me/.kube/config")],
                "{cleared:?}"
            );
        }
        assert_eq!(
            kubeconfig_files(None, &saved, None, Some(home)).unwrap(),
            [PathBuf::from("/saved/A")]
        );
        for refused in [" /tmp/k ", "\t", "\n", "/tmp/k\n"] {
            let why = typed_kubeconfig(refused).unwrap_err();
            assert!(why.starts_with("the kubeconfig "), "{why}");
            assert!(!why.contains("/tmp/k"), "never the typed value: {why}");
            assert!(
                kubeconfig_files(Some(refused), &saved, None, Some(home)).is_err(),
                "{refused:?}"
            );
        }
        assert_eq!(typed_kubeconfig("/tmp/k"), Ok(Some("/tmp/k")));
    }

    /// Review finding r4927408279: the kubeconfig files together are read
    /// within one budget, as the connection reads them, and a reply lists
    /// context names only up to its own budget, saying how many it left out.
    #[test]
    fn contexts_are_read_and_listed_within_a_budget() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        let three = dir.path().join("three");
        std::fs::write(
            &one,
            "current-context: a\ncontexts:\n- name: a\n- name: b\n",
        )
        .unwrap();
        std::fs::write(&two, "contexts:\n- name: c\n- name: a\n").unwrap();
        std::fs::write(&three, "contexts:\n- name: d\n").unwrap();
        let files = [one.clone(), two.clone(), three.clone()];
        let budget = std::fs::metadata(&one).unwrap().len() + 4;
        let found = kube_contexts_within(&files, budget);
        assert_eq!(found.contexts, ["a", "b"], "{found:?}");
        assert_eq!(found.current.as_deref(), Some("a"));
        assert_eq!(found.problems.len(), 1, "{found:?}");
        assert!(
            found.problems[0].contains("together are larger than"),
            "{found:?}"
        );
        // Within the budget: every file, each name once, in merge order.
        let found = kube_contexts(&files);
        assert_eq!(found.contexts, ["a", "b", "c", "d"]);
        assert!(found.problems.is_empty(), "{found:?}");

        // The reply's cap: `"a",` and `"b",` fit in 8 bytes, `"c",` does not.
        let capped = found.clone().capped(8);
        assert_eq!(capped.contexts, ["a", "b"]);
        assert_eq!(capped.current.as_deref(), Some("a"));
        assert!(
            capped.problems[0].contains("defines 4 contexts"),
            "{capped:?}"
        );
        let capped = KubeContexts {
            current: Some("d".into()),
            ..found.clone()
        }
        .capped(8);
        assert_eq!(
            capped.current, None,
            "a current context not listed is not proposed"
        );
        assert_eq!(found.clone().capped(MAX_LISTED_CONTEXT_BYTES), found);
    }

    /// Review finding r4927408291: a `current-context` that names no
    /// context any file defines is not proposed, by the daemon's reply or by
    /// a guide's offer of an older reply that carries it, while the listed
    /// contexts still are; a defined one still is.
    #[test]
    fn a_dangling_current_context_is_not_proposed() {
        let dir = tempfile::tempdir().unwrap();
        let kubeconfig = dir.path().join("config");
        std::fs::write(
            &kubeconfig,
            "apiVersion: v1\nkind: Config\ncurrent-context: deleted\ncontexts:\n- name: dev\n  context: {cluster: c}\n- name: prod\n  context: {cluster: c}\n",
        )
        .unwrap();
        let found = kube_contexts(std::slice::from_ref(&kubeconfig));
        assert_eq!(found.contexts, ["dev", "prod"]);
        assert_eq!(found.current, None);
        assert_eq!(found.withheld, 0, "it is not a context the deck withholds");
        assert!(found.problems.is_empty(), "{found:?}");

        let older_reply = KubeContexts {
            current: Some("deleted".into()),
            ..found.clone()
        };
        let offer = older_reply.offer();
        assert_eq!(offer.current, None);
        assert_eq!(offer.contexts, ["dev", "prod"]);
        assert!(offer.not_offered.is_empty(), "{offer:?}");
        // Saving the dangling name is refused, as it was.
        assert!(context_offered_by("deleted", &found).is_err());

        let defined = KubeContexts {
            current: Some("prod".into()),
            ..found
        };
        assert_eq!(defined.offer().current.as_deref(), Some("prod"));
    }

    /// PRD #2662 M5c fix round 6 (A6-4): an unnamed context in a kubeconfig
    /// is no choice: it is neither listed nor offered.
    #[test]
    fn an_unnamed_context_is_not_listed() {
        let (contexts, current) = contexts_in(
            "contexts:\n- name: ''\n  context: {cluster: a}\n- name: dev\n  context: {cluster: a}\ncurrent-context: dev\n",
        )
        .unwrap();
        assert_eq!(contexts, ["dev"]);
        assert_eq!(current.as_deref(), Some("dev"));
        assert!(!offerable(""));
    }

    /// PRD #2662 M5c fix round 6: a context is saved with a kubeconfig that
    /// was read only when that kubeconfig offers it; an empty one follows its
    /// current-context, and a kubeconfig that could not be read has nothing
    /// to judge against.
    #[test]
    fn a_context_is_judged_against_the_kubeconfig_saved_with_it() {
        let found = KubeContexts {
            files: vec!["/k/B".into()],
            contexts: vec!["b1".into(), "b\u{202e}2".into()],
            current: Some("b1".into()),
            problems: vec![],
            withheld: 0,
        };
        assert_eq!(context_offered_by("b1", &found), Ok(()));
        assert_eq!(context_offered_by("", &found), Ok(()));
        let refused = context_offered_by("a1", &found).unwrap_err();
        assert!(
            refused.starts_with("the context is not one /k/B offers (it offers b1)"),
            "{refused}"
        );
        // MD1 fix round 4 (R4-1): never the context it refuses.
        assert!(!refused.contains("a1"), "{refused}");
        let hidden = context_offered_by("b\u{202e}2", &found).unwrap_err();
        assert!(!hidden.contains('\u{202e}'), "{hidden}");
        // A kubeconfig that was read and names no context offers none.
        let empty = KubeContexts {
            files: vec!["/k/E".into()],
            ..KubeContexts::default()
        };
        assert!(context_offered_by("e1", &empty).is_err());
        // One that could not be read lists nothing to judge against.
        let unread = KubeContexts {
            files: vec!["/k/missing".into()],
            problems: vec!["/k/missing could not be read: No such file or directory".into()],
            ..KubeContexts::default()
        };
        assert_eq!(context_offered_by("m1", &unread), Ok(()));
    }

    /// PRD #2662 M5c fix round 6: the daemon's first half of a pair save
    /// reads the kubeconfig the pair leaves in effect: the one given, the
    /// saved one when none is, and the daemon's own lookup for an emptied
    /// field; it refuses a context that kubeconfig, read, does not offer.
    #[tokio::test]
    async fn a_pair_is_judged_against_the_kubeconfig_it_leaves_in_effect() {
        let dir = tempfile::tempdir().unwrap();
        let kubeconfig = |name: &str, contexts: &[&str]| {
            let path = dir.path().join(name);
            let list: String = contexts
                .iter()
                .map(|c| format!("- name: {c}\n  context: {{cluster: c}}\n"))
                .collect();
            std::fs::write(
                &path,
                format!("contexts:\n{list}current-context: {}\n", contexts[0]),
            )
            .unwrap();
            path
        };
        let a = kubeconfig("a", &["a1"]);
        let b = kubeconfig("b", &["b1"]);
        let fallback = kubeconfig("fallback", &["f1"]);
        let settings = dir.path().join("substrate.toml");
        std::fs::write(
            &settings,
            format!("kubeconfig = {:?}\n", a.display().to_string()),
        )
        .unwrap();
        let env = super::super::check::CheckEnv {
            home: Some(dir.path().to_path_buf()),
            kubeconfig_env: Some(fallback.display().to_string()),
            cluster: None,
        };
        let pair = |kubeconfig: Option<&str>, context: &str| {
            cluster_pair_in_effect(
                kubeconfig.map(str::to_string),
                context.to_string(),
                settings.clone(),
                &env,
            )
        };
        assert_eq!(pair(None, "a1").await, Ok(Some(a.clone())));
        assert!(pair(None, "b1").await.unwrap_err().contains("is not one"));
        let b_text = b.display().to_string();
        assert_eq!(pair(Some(&b_text), "b1").await, Ok(Some(b.clone())));
        assert!(pair(Some(&b_text), "a1").await.is_err());
        assert_eq!(pair(Some(""), "f1").await, Ok(None));
        assert!(pair(Some(""), "a1").await.is_err());
        assert_eq!(pair(Some(&b_text), "").await, Ok(Some(b)));
        assert!(
            pair(None, " a1 ")
                .await
                .unwrap_err()
                .contains("spaces at either end")
        );
        assert!(pair(Some("\t"), "").await.is_err());
    }

    /// Review finding r4927408306: a node lookup that never answers does not
    /// cost the `LoadBalancer` address the Services already gave; when the
    /// Services give both addresses the nodes are not asked for at all.
    #[tokio::test(start_paused = true)]
    async fn a_stalled_node_lookup_keeps_the_load_balancer_addresses() {
        let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
        let services = json!({"items": [
            {"spec": {"type": "LoadBalancer", "selector": {"app": "ate-api-server"},
                      "ports": [{"port": 443}]},
             "status": {"loadBalancer": {"ingress": [{"ip": "10.0.0.7"}]}}},
            {"spec": {"type": "NodePort", "selector": {"app": "atenet-router"},
                      "ports": [{"name": "connect-tls", "port": 8444, "nodePort": 30844}]}},
        ]});
        let found = propose_with_nodes(&services, std::future::pending(), deadline).await;
        assert_eq!(found.control_api.as_deref(), Some("10.0.0.7:443"));
        assert_eq!(found.router, None);
        assert_eq!(found.notes.len(), 1, "{found:?}");
        assert!(
            found.notes[0].contains("nodes were not listed"),
            "{found:?}"
        );
        assert!(tokio::time::Instant::now() >= deadline);

        // Both from LoadBalancers: the nodes are never awaited.
        let started = tokio::time::Instant::now();
        let services = json!({"items": [
            {"spec": {"type": "LoadBalancer", "selector": {"app": "ate-api-server"},
                      "ports": [{"port": 443}]},
             "status": {"loadBalancer": {"ingress": [{"ip": "10.0.0.7"}]}}},
            {"spec": {"type": "LoadBalancer", "selector": {"app": "atenet-router"},
                      "ports": [{"name": "connect-tls", "port": 8444}]},
             "status": {"loadBalancer": {"ingress": [{"hostname": "router.example"}]}}},
        ]});
        let found = propose_with_nodes(
            &services,
            std::future::pending(),
            started + DISCOVERY_TIMEOUT,
        )
        .await;
        assert_eq!(found.router.as_deref(), Some("router.example:8444"));
        assert!(found.notes.is_empty(), "{found:?}");
        assert_eq!(tokio::time::Instant::now(), started);

        // A node lookup that answers in time still gives the NodePort address.
        let nodes = json!({"items": [{"status": {"addresses": [
            {"type": "InternalIP", "address": "172.18.0.2"}]}}]});
        let services = json!({"items": [
            {"spec": {"type": "NodePort", "selector": {"app": "atenet-router"},
                      "ports": [{"name": "connect-tls", "port": 8444, "nodePort": 30844}]}},
        ]});
        let found = propose_with_nodes(
            &services,
            async move { nodes },
            tokio::time::Instant::now() + DISCOVERY_TIMEOUT,
        )
        .await;
        assert_eq!(found.router.as_deref(), Some("172.18.0.2:30844"));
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

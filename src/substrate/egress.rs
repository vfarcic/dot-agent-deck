//! PRD #2662 M5a: what an agent in Substrate may reach on the network.
//!
//! Substrate refuses every name an actor's egress policy does not allow
//! (its DNS answers `NXDOMAIN`), and an actor with no policy reaches
//! nothing. So every actor gets a policy ([`policy`]), the union of:
//!
//! - the hosts of the credentials it was given, each rule carrying the
//!   headers the gateway injects there ([`super::credentials`]);
//! - the deck's curated package registries ([`DEFAULT_REGISTRIES`]), unless
//!   `network.defaults = off`;
//! - the deck's `network.allow`;
//! - the hosts a person allowed for this agent alone.
//!
//! One `https` rule per host pattern; Substrate ranks an exact name above a
//! wildcard, so a credential's exact host keeps its headers even when a
//! wildcard covering it is also allowed. Pure: nothing here talks to the
//! cluster.

use super::ateapi_v1 as api;
use super::credentials::Grant;
use super::settings::{NetworkSettings, SubstrateSettings};
use crate::event::AgentType;

/// The name of the actor's egress policy (Substrate requires `default`).
pub const EGRESS_POLICY: &str = "default";

/// The most rules Substrate takes in one policy.
pub const MAX_RULES: usize = 256;

/// The package registries and code hosts every agent may reach unless the
/// deck turns them off (`network.defaults = off`): agents need them for
/// ordinary work, and a blocked registry makes npm retry silently for over a
/// minute.
pub const DEFAULT_REGISTRIES: &[&str] = &[
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "crates.io",
    "index.crates.io",
    "static.crates.io",
    "proxy.golang.org",
    "sum.golang.org",
    "github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
    "ghcr.io",
    "deb.debian.org",
];

/// The hosts `agent` looks up by itself, whatever it is asked to do, and uses
/// for nothing but usage reports, update checks or a look-up as it starts:
/// blocked like any other host, but its card does not say so
/// ([`crate::agent_pty::BlockedView`]). One its work may need is not here even
/// where the agent also looks it up by itself: its maker's site, a sign-in, a
/// model or an MCP server's.
pub fn background_hosts(agent: Option<&AgentType>) -> &'static [&'static str] {
    match agent {
        Some(AgentType::ClaudeCode) => &[
            "http-intake.logs.us5.datadoghq.com",
            "browser-intake-us5-datadoghq.com",
            "downloads.claude.ai",
        ],
        Some(AgentType::Codex) => &["ab.chatgpt.com"],
        Some(AgentType::OpenCode) => &["models.opencode.ai"],
        Some(AgentType::Antigravity) => &[
            "antigravity-cli-auto-updater-974169037036.us-central1.run.app",
            "play.googleapis.com",
        ],
        _ => &[],
    }
}

/// What one agent's network is built from.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub settings: &'a SubstrateSettings,
    pub credentials: &'a [Grant],
    /// Hosts a person allowed for this agent alone.
    pub agent: &'a [String],
}

/// `value` as a host pattern Substrate accepts: a lowercase DNS name, or one
/// with `*` as its whole leftmost label. Answers the normalized pattern. A
/// refusal does not repeat the value (M9c re-audit R2): it may be a
/// credential pasted into the wrong place, which is refused too.
pub fn validate_pattern(value: &str) -> Result<String, String> {
    if crate::substrate::repository::holds_credential(value) {
        return Err(
            "that looks like a credential (a token or a key), not a host name: give a name such as docs.example.com"
                .into(),
        );
    }
    let pattern = value.trim().to_ascii_lowercase();
    let refuse = || {
        "that is not a host name: give a name such as docs.example.com, or *.example.com for every name one label under it (no scheme, port, path or address)".to_string()
    };
    let name = pattern.strip_prefix("*.").unwrap_or(&pattern);
    if !super::settings::is_host_name(name) || !name.contains('.') {
        return Err(refuse());
    }
    // An address is not a name Substrate matches.
    if name
        .split('.')
        .all(|l| l.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(refuse());
    }
    Ok(pattern)
}

/// A comma-separated list of patterns, each validated, normalized and
/// deduplicated, in the order given.
pub fn parse_patterns(value: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for item in value.split(',').map(str::trim).filter(|i| !i.is_empty()) {
        let pattern = validate_pattern(item)?;
        if !out.contains(&pattern) {
            out.push(pattern);
        }
    }
    Ok(out)
}

/// Whether `pattern` matches the DNS name `name`, as Substrate matches: a
/// wildcard replaces exactly one leftmost label.
pub fn matches(pattern: &str, name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    match pattern.strip_prefix("*.") {
        Some(rest) => name
            .split_once('.')
            .is_some_and(|(first, tail)| !first.is_empty() && tail == rest),
        None => name == pattern,
    }
}

/// Whether any pattern in `list` matches `name`.
pub fn allowed_by(list: &[String], name: &str) -> bool {
    list.iter().any(|p| matches(p, name))
}

/// Whether the curated registries are on (`network.defaults`, default on).
fn registries_on(network: &NetworkSettings) -> bool {
    !network
        .defaults
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("off"))
}

/// The deck's own allow list: `network.allow`, plus [`DEFAULT_REGISTRIES`]
/// unless they are off. What `substrate show` lists as the resolved set.
pub fn deck_list(settings: &SubstrateSettings) -> Vec<String> {
    network_list(&settings.network)
}

/// [`deck_list`], of the deck's network settings alone.
pub fn network_list(network: &NetworkSettings) -> Vec<String> {
    let mut list: Vec<String> = if registries_on(network) {
        DEFAULT_REGISTRIES.iter().map(|h| h.to_string()).collect()
    } else {
        Vec::new()
    };
    // A hand edit that does not parse is treated as unset, as every key is.
    list.extend(
        network
            .allow
            .as_deref()
            .and_then(|v| parse_patterns(v).ok())
            .unwrap_or_default(),
    );
    list.sort();
    list.dedup();
    list
}

/// `network` less every host `newest` does not allow: what is left of an
/// older list once a newer one was saved. The same settings when nothing is
/// taken out.
pub fn narrowed(network: &NetworkSettings, newest: &NetworkSettings) -> NetworkSettings {
    let allowed = network_list(newest);
    let registries = registries_on(newest) || !registries_on(network);
    let mut hosts = if registries {
        own_hosts(network)
    } else {
        network_list(network)
    };
    let before = hosts.len();
    hosts.retain(|host| allowed_by(&allowed, host));
    if registries && hosts.len() == before {
        return network.clone();
    }
    naming(network, registries, &hosts)
}

/// As much of `network` as `fits` takes: its hosts in order, less each one
/// that does not fit beside those before it. A list is taken with fewer hosts
/// whenever it is taken with more.
pub fn as_much_as_fits(
    network: &NetworkSettings,
    fits: impl Fn(&NetworkSettings) -> bool,
) -> NetworkSettings {
    let registries = fits(&naming(network, true, &[]));
    let hosts = if registries {
        own_hosts(network)
    } else {
        network_list(network)
    };
    let mut kept: Vec<String> = Vec::new();
    for host in hosts {
        kept.push(host);
        if !fits(&naming(network, registries, &kept)) {
            kept.pop();
        }
    }
    naming(network, registries, &kept)
}

/// `network.allow`'s hosts, without the registries.
fn own_hosts(network: &NetworkSettings) -> Vec<String> {
    let allow = network.allow.as_deref().unwrap_or("");
    parse_patterns(allow).unwrap_or_default()
}

/// Settings allowing `hosts`, with the registries as `network` has them, or
/// off.
fn naming(network: &NetworkSettings, registries: bool, hosts: &[String]) -> NetworkSettings {
    NetworkSettings {
        allow: Some(hosts.join(",")),
        defaults: if registries {
            network.defaults.clone()
        } else {
            Some("off".into())
        },
    }
}

/// The host patterns the agent may reach, sorted and deduplicated.
pub fn allow_list(inputs: Inputs<'_>) -> Vec<String> {
    let mut list: Vec<String> = inputs.credentials.iter().map(|g| g.host.clone()).collect();
    list.extend(deck_list(inputs.settings));
    list.extend(inputs.agent.iter().filter_map(|p| validate_pattern(p).ok()));
    list.sort();
    list.dedup();
    list
}

/// The Secret a credential is in (`<namespace>/<secret>/<key>`), as the
/// `ate-secret://` URI the reference Kubernetes provider resolves.
pub fn credential_uri(secret: &str) -> Option<String> {
    let (namespace, name, key) = super::settings::secret_ref_parts(secret)?;
    Some(format!(
        "ate-secret://k8s.io/default/{namespace}/{name}/{key}"
    ))
}

/// In the daemon's environment, e2e builds only: a DNS suffix (e.g.
/// `dad-stub.svc.cluster.local`). Each credential host's rule gets a
/// cleartext twin on `<host with dots as dashes>.<suffix>` carrying the same
/// headers, so the KinD test's stub upstream (`scripts/substrate-kind.sh
/// stub`) sees what the gateway injects (`substrate/kind/004`). The agent's
/// project is cloned from the twin of its remote's host too.
pub const E2E_CREDENTIAL_STUB_ENV: &str = "DOT_AGENT_DECK_E2E_CREDENTIAL_STUB";

/// The stub host standing in for `host` under `suffix`.
pub fn stub_host(host: &str, suffix: &str) -> String {
    format!("{}.{suffix}", host.replace('.', "-"))
}

/// A cleartext `http` rule on [`stub_host`] for each rule that names one
/// host, with the same headers, or none.
pub fn stub_rules(rules: &[api::EgressRule], suffix: &str) -> Vec<api::EgressRule> {
    rules
        .iter()
        .filter_map(|r| r.https.as_ref())
        .filter_map(|https| Some((https.hostnames.first()?, https.effects.clone())))
        .filter(|(host, _)| !host.starts_with('*'))
        .map(|(host, effects)| api::EgressRule {
            http: Some(api::HttpRule {
                hostnames: vec![stub_host(host, suffix)],
                ports: None,
                effects,
            }),
            ..Default::default()
        })
        .collect()
}

/// The suffix [`E2E_CREDENTIAL_STUB_ENV`] names; `None` outside e2e builds.
pub(crate) fn e2e_stub() -> Option<String> {
    #[cfg(feature = "e2e")]
    let stub = std::env::var(E2E_CREDENTIAL_STUB_ENV)
        .ok()
        .filter(|s| !s.is_empty());
    #[cfg(not(feature = "e2e"))]
    let stub: Option<String> = None;
    stub
}

/// `url`, a git remote over HTTPS, on the [`stub_host`] of its host.
pub(crate) fn stub_url(url: &str, suffix: &str) -> Option<String> {
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    Some(format!("http://{}/{path}", stub_host(host, suffix)))
}

/// The agent's egress policy in `atespace`: one `https` rule per pattern of
/// [`allow_list`], each credential host's carrying the headers the gateway
/// injects there. Refused when it would hold more rules than Substrate takes.
pub fn policy(atespace: &str, inputs: Inputs<'_>) -> Result<api::EgressPolicy, String> {
    policy_with_stub(atespace, inputs, e2e_stub().as_deref())
}

/// [`policy`], with a [`stub_rules`] twin for each host when
/// `stub` names a suffix ([`E2E_CREDENTIAL_STUB_ENV`]).
fn policy_with_stub(
    atespace: &str,
    inputs: Inputs<'_>,
    stub: Option<&str>,
) -> Result<api::EgressPolicy, String> {
    let list = allow_list(inputs);
    let mut rules = list
        .into_iter()
        .map(|host| {
            let mut replace_headers: Vec<api::CredentialHeader> = Vec::new();
            for grant in inputs.credentials.iter().filter(|g| g.host == host) {
                let Some(uri) = credential_uri(&grant.secret) else {
                    continue;
                };
                // One value per header on a host: the first credential wins.
                let header = grant.credential.header();
                if !replace_headers.iter().any(|h| h.header == header) {
                    replace_headers.push(api::CredentialHeader {
                        header: header.to_string(),
                        prefix: grant.credential.prefix().to_string(),
                        credential_uri: uri,
                        actor_jwt: None,
                    });
                }
            }
            api::EgressRule {
                https: Some(api::HttpsRule {
                    hostnames: vec![host],
                    ports: None,
                    effects: (!replace_headers.is_empty())
                        .then_some(api::HttpRuleEffects { replace_headers }),
                }),
                ..Default::default()
            }
        })
        .collect::<Vec<api::EgressRule>>();
    if let Some(suffix) = stub {
        rules.extend(stub_rules(&rules, suffix));
    }
    // Every rule the policy holds is counted, the stub's included.
    if rules.len() > MAX_RULES {
        return Err(format!(
            "the agent's network names {} hosts, more than the {MAX_RULES} Substrate takes in one policy; shorten network.allow",
            rules.len()
        ));
    }
    Ok(api::EgressPolicy {
        metadata: Some(api::ResourceMetadata {
            atespace: atespace.to_string(),
            name: EGRESS_POLICY.to_string(),
            ..Default::default()
        }),
        rules,
    })
}

#[cfg(test)]
mod tests {
    use super::super::credential_list::listed;
    use super::super::credentials::granted;
    use super::*;
    use spec::spec;

    fn settings(pairs: &[(&str, &str)]) -> SubstrateSettings {
        let mut s = SubstrateSettings::default();
        for (k, v) in pairs {
            s.apply(k, v).unwrap_or_else(|e| panic!("{k}={v}: {e}"));
        }
        s
    }

    #[test]
    fn a_site_an_agent_s_work_may_need_is_no_background_host() {
        use AgentType::*;
        for (agent, host) in [
            (ClaudeCode, "claude.ai"),
            (ClaudeCode, "mcp-proxy.anthropic.com"),
            (Codex, "chatgpt.com"),
            (OpenCode, "opencode.ai"),
            (Pi, "pi.dev"),
            (Antigravity, "antigravity.google"),
            (Antigravity, "cloudcode-pa.googleapis.com"),
        ] {
            assert!(!background_hosts(Some(&agent)).contains(&host), "{host}");
        }
    }

    /// Scenario: the deck's network is changed from one list to another, with the curated registries on or off in each. What is left of the older list names nothing the newer one does not allow, keeps a site a newer wildcard covers, keeps the registries only while the newer list has them, and is the same settings when nothing was taken out. Cut to a number of rules, a list keeps as many of its sites as fit, the registries as a whole first.
    #[spec("substrate/net/014")]
    #[test]
    fn net_014_an_older_list_is_narrowed_to_a_newer_one() {
        let network = |allow: &str, defaults: Option<&str>| NetworkSettings {
            allow: Some(allow.into()),
            defaults: defaults.map(str::to_string),
        };
        for (older, newer, left) in [
            (
                ("a.x.com,b.x.com", None),
                ("b.x.com,c.x.com", None),
                "b.x.com",
            ),
            (("a.x.com", None), ("*.x.com", None), "a.x.com"),
            (("*.x.com", None), ("a.x.com", None), ""),
            (
                ("pypi.org,a.x.com", None),
                ("pypi.org", Some("off")),
                "pypi.org",
            ),
            (("pypi.org,a.x.com", Some("off")), ("", None), "pypi.org"),
            (("", None), ("a.x.com", Some("off")), ""),
        ] {
            let older = network(older.0, older.1);
            let newer = network(newer.0, newer.1);
            let narrow = narrowed(&older, &newer);
            let mut want = parse_patterns(left).unwrap();
            if registries_on(&older) && registries_on(&newer) {
                want.extend(DEFAULT_REGISTRIES.iter().map(|h| h.to_string()));
            }
            want.sort();
            want.dedup();
            assert_eq!(network_list(&narrow), want, "{older:?} under {newer:?}");
            assert_eq!(narrowed(&older, &older), older);
        }

        let full = network("a.x.com,b.x.com", None);
        let cut = |rules: usize| {
            network_list(&as_much_as_fits(&full, |n| network_list(n).len() <= rules))
        };
        let registries = DEFAULT_REGISTRIES.len();
        assert_eq!(cut(registries + 2), network_list(&full));
        assert!(cut(registries + 1).contains(&"a.x.com".to_string()));
        assert_eq!(cut(registries + 1).len(), registries + 1);
        assert_eq!(cut(3).len(), 3);
        assert!(cut(0).is_empty());
    }

    fn rule<'a>(policy: &'a api::EgressPolicy, host: &str) -> Option<&'a api::HttpsRule> {
        policy
            .rules
            .iter()
            .filter_map(|r| r.https.as_ref())
            .find(|r| r.hostnames.iter().any(|h| h == host))
    }

    fn headers(rule: &api::HttpsRule) -> Vec<(String, String, String)> {
        rule.effects
            .as_ref()
            .map(|e| {
                e.replace_headers
                    .iter()
                    .map(|h| (h.header.clone(), h.prefix.clone(), h.credential_uri.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The KinD test's stub twins: a cleartext rule per host, carrying the
    /// same headers as the host's own; a wildcard gets none.
    #[test]
    fn stub_rules_twin_each_host() {
        let s = settings(&[
            ("network.allow", "*.example.com,docs.example.com"),
            ("network.defaults", "off"),
        ]);
        let list = listed(&[("anthropic", "s/anthropic/api-key")]);
        let creds = granted(Some(&AgentType::OpenCode), &list);
        let p = policy(
            "a",
            Inputs {
                settings: &s,
                credentials: &creds,
                agent: &[],
            },
        )
        .unwrap();
        let twins = stub_rules(&p.rules, "dad-stub.svc.cluster.local");
        assert_eq!(twins.len(), 2, "{twins:?}");
        for (host, stub) in [
            ("api.anthropic.com", "api-anthropic-com"),
            ("docs.example.com", "docs-example-com"),
        ] {
            let name = format!("{stub}.dad-stub.svc.cluster.local");
            let twin = twins
                .iter()
                .filter_map(|r| r.http.as_ref())
                .find(|http| http.hostnames == [name.as_str()])
                .unwrap_or_else(|| panic!("no {name}: {twins:?}"));
            assert_eq!(
                twin.effects,
                rule(&p, host).unwrap().effects,
                "the twin sends what the real host's rule does"
            );
            assert_eq!(twin.effects.is_some(), host == "api.anthropic.com");
        }
    }

    /// Scenario: Build the egress policy of a Claude Code agent whose deck lists a Claude subscription beside an API key. The `api.anthropic.com` rule replaces `authorization` with `Bearer ` and the token Secret's reference and carries no `x-api-key`, the KinD stub's twin carries the same, and the rule count is unchanged.
    #[spec("substrate/creds/008")]
    #[test]
    fn creds_008_a_subscription_agent_s_anthropic_rule_carries_the_bearer_token() {
        let s = SubstrateSettings::default();
        let list = listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("claude-subscription", "s/claude/token"),
        ]);
        let credentials = granted(Some(&AgentType::ClaudeCode), &list);
        let inputs = Inputs {
            settings: &s,
            credentials: &credentials,
            agent: &[],
        };
        let p = policy("a", inputs).unwrap();
        let anthropic = rule(&p, "api.anthropic.com").unwrap();
        assert_eq!(
            headers(anthropic),
            vec![(
                "authorization".into(),
                "Bearer ".into(),
                "ate-secret://k8s.io/default/s/claude/token".into()
            )]
        );
        assert_eq!(p.rules.len(), allow_list(inputs).len(), "one rule per host");
        let twins = stub_rules(&p.rules, "dad-stub.svc.cluster.local");
        let twin = twins
            .iter()
            .filter_map(|r| r.http.as_ref())
            .find(|r| r.hostnames == ["api-anthropic-com.dad-stub.svc.cluster.local"])
            .expect("the stub twin");
        assert_eq!(twin.effects, anthropic.effects);
    }

    /// Scenario: Build an agent's egress policy from the deck's settings, its credentials and a host allowed for it alone. The policy is the union, one rule per host, the credential hosts carry the gateway's headers (an exact host keeps them beside a wildcard that also covers it), `network.defaults = off` drops the curated registries, patterns are checked as Substrate checks them, and a list over Substrate's 256 rules is refused with the count.
    #[spec("substrate/net/001")]
    #[test]
    fn net_001_the_policy_is_the_union_one_rule_per_host() {
        let s = settings(&[("network.allow", "docs.example.com, *.anthropic.com")]);
        let list = listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("git:github.com", "s/github"),
            ("git:gitlab.example.com", "s/gitlab"),
        ]);
        let credentials = granted(Some(&AgentType::ClaudeCode), &list);
        let agent = vec![
            "*.internal.example.com".to_string(),
            "pypi.example.net".to_string(),
        ];
        let inputs = Inputs {
            settings: &s,
            credentials: &credentials,
            agent: &agent,
        };
        let list = allow_list(inputs);
        for host in [
            "api.anthropic.com",
            "api.github.com",
            "github.com",
            "gitlab.example.com",
            "docs.example.com",
            "*.anthropic.com",
            "*.internal.example.com",
            "pypi.example.net",
            "registry.npmjs.org",
            "pypi.org",
            "deb.debian.org",
        ] {
            assert!(list.iter().any(|h| h == host), "{host} in {list:?}");
        }
        let mut sorted = list.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            list, sorted,
            "sorted, no duplicates (github.com is a default and a git host)"
        );

        let p = policy("space", inputs).expect("fits");
        let meta = p.metadata.as_ref().unwrap();
        assert_eq!(
            (meta.atespace.as_str(), meta.name.as_str()),
            ("space", "default")
        );
        assert_eq!(p.rules.len(), list.len(), "one rule per host");
        for r in &p.rules {
            let https = r.https.as_ref().expect("every rule is https");
            assert_eq!(https.hostnames.len(), 1);
        }
        assert_eq!(
            headers(rule(&p, "api.anthropic.com").unwrap()),
            vec![(
                "x-api-key".into(),
                String::new(),
                "ate-secret://k8s.io/default/s/anthropic/api-key".into()
            )]
        );
        assert!(
            headers(rule(&p, "*.anthropic.com").unwrap()).is_empty(),
            "the wildcard carries no key"
        );
        assert_eq!(
            headers(rule(&p, "api.github.com").unwrap()),
            vec![(
                "authorization".into(),
                "token ".into(),
                "ate-secret://k8s.io/default/s/github/token".into()
            )]
        );
        for (git, secret) in [("github.com", "github"), ("gitlab.example.com", "gitlab")] {
            assert_eq!(
                headers(rule(&p, git).unwrap()),
                vec![(
                    "authorization".into(),
                    "Basic ".into(),
                    format!("ate-secret://k8s.io/default/s/{secret}/basic")
                )],
                "{git}"
            );
        }
        assert!(headers(rule(&p, "pypi.org").unwrap()).is_empty());

        // Defaults off: the registries go, and nothing is left.
        let off = settings(&[("network.defaults", "off")]);
        assert!(!registries_on(&off.network));
        assert!(registries_on(&NetworkSettings::default()));
        let list = allow_list(Inputs {
            settings: &off,
            credentials: &[],
            agent: &[],
        });
        assert_eq!(list, Vec::<String>::new());
        assert_eq!(deck_list(&off), Vec::<String>::new());
        assert!(
            deck_list(&SubstrateSettings::default())
                .iter()
                .any(|h| h == "registry.npmjs.org")
        );
        // No credentials and nothing allowed still writes a policy.
        let p = policy(
            "space",
            Inputs {
                settings: &off,
                credentials: &[],
                agent: &[],
            },
        )
        .unwrap();
        assert!(p.rules.is_empty());

        // Patterns.
        assert_eq!(
            validate_pattern("Docs.Example.COM").as_deref(),
            Ok("docs.example.com")
        );
        assert_eq!(
            validate_pattern("*.example.com").as_deref(),
            Ok("*.example.com")
        );
        for bad in [
            "",
            "https://x.com",
            "x.com:443",
            "x.com/a",
            "a.*.com",
            "*",
            "**.x.com",
            "foo..x.com",
            "x.com.",
            "-x.com",
            "1.2.3.4",
            "https://docs.example.com/fake-path-0451",
            "glpat-Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4w.example.com",
        ] {
            let why = validate_pattern(bad).unwrap_err();
            assert!(why.contains("host name"), "{bad:?}: {why}");
            assert!(
                // A one-character value is in any sentence; "*" is in the example.
                bad.len() < 2 || !why.contains(bad.trim_start_matches("https://")),
                "{bad:?} is repeated: {why}"
            );
            assert!(
                !why.contains("fake-path") && !why.contains("glpat-"),
                "{why}"
            );
        }
        assert_eq!(
            parse_patterns("a.com, *.b.com,a.com").unwrap(),
            vec!["a.com".to_string(), "*.b.com".to_string()]
        );
        assert!(parse_patterns("a.com, bad host").is_err());
        assert!(matches("*.example.com", "api.example.com"));
        assert!(!matches("*.example.com", "example.com"));
        assert!(!matches("*.example.com", "a.b.example.com"));
        assert!(matches("pypi.org", "PyPI.org."));
        assert!(!matches("pypi.org", "files.pypi.org"));
        assert!(allowed_by(
            &["*.a.com".to_string(), "b.com".to_string()],
            "b.com"
        ));

        // `substrate show` lists the deck's list as it resolves.
        let file = std::path::Path::new("/cfg/substrate.toml");
        let shown = super::super::cli::render_settings(&super::super::settings::view(
            &s,
            file,
            &super::super::cluster_deck::fixture::install(),
            Vec::new(),
        ));
        assert!(
            shown.contains("every agent may reach: ")
                && shown.contains("docs.example.com")
                && shown.contains("registry.npmjs.org"),
            "{shown}"
        );
        let shown_off = super::super::cli::render_settings(&super::super::settings::view(
            &off,
            file,
            &super::super::cluster_deck::fixture::install(),
            Vec::new(),
        ));
        assert!(
            shown_off.contains("every agent may reach: only the hosts its credentials are for"),
            "{shown_off}"
        );

        // Over Substrate's limit: refused with the count.
        let many: Vec<String> = (0..300).map(|i| format!("h{i}.example.com")).collect();
        let why = policy(
            "space",
            Inputs {
                settings: &off,
                credentials: &[],
                agent: &many,
            },
        )
        .unwrap_err();
        assert!(why.contains("300") && why.contains("256"), "{why}");
    }

    /// Scenario: the KinD credential test's daemon adds a stub rule beside each host's (Qodo summary item 47). A list that fits 256 rules without the stub rules and not with them is refused by the deck, which counts every rule it would send, instead of by Substrate after the actor is made.
    #[test]
    fn the_rule_limit_counts_the_stub_rules() {
        let s = settings(&[("network.defaults", "off")]);
        let list = listed(&[("anthropic", "s/anthropic/api-key")]);
        let credentials = granted(Some(&AgentType::OpenCode), &list);
        // api.anthropic.com takes one of the rules; a wildcard has no twin.
        let agent: Vec<String> = (0..MAX_RULES - 1)
            .map(|i| format!("*.h{i}.example.com"))
            .collect();
        let with = |agent: &[String], stub| {
            policy_with_stub(
                "a",
                Inputs {
                    settings: &s,
                    credentials: &credentials,
                    agent,
                },
                stub,
            )
            .map(|p| p.rules.len())
        };
        assert_eq!(with(&agent, None), Ok(MAX_RULES));
        let why = with(&agent, Some("stub.test")).unwrap_err();
        assert!(why.contains("257"), "{why}");
        assert_eq!(with(&agent[1..], Some("stub.test")), Ok(MAX_RULES));
    }

    /// Scenario: A deck lists every kind of credential, two git hosts among them, and a person allows sites for the deck and for one agent: an ordinary host, a wildcard, and hosts beside the credentials' own (another name of the model providers' and of a git host). For each kind of agent, every credential's host is sent its own row's Secret and no other's, and no allowed site or registry is sent any.
    #[spec("substrate/creds/019")]
    #[test]
    fn creds_019_each_value_goes_to_its_own_host_and_an_allowed_site_gets_none() {
        let list = listed(&[
            ("anthropic", "s/anthropic/api-key"),
            ("claude-subscription", "s/claude/token"),
            ("openai", "s/openai/api-key"),
            ("git:github.com", "s/github"),
            ("git:gitlab.example.com", "s/gitlab"),
        ]);
        let s = settings(&[(
            "network.allow",
            "docs.example.com,*.example.com,*.anthropic.com,console.anthropic.com,*.github.com",
        )]);
        let agent = ["files.openai.com", "gitlab.example.org"].map(String::from);
        let git = [
            ("api.github.com", "github/token"),
            ("github.com", "github/basic"),
            ("gitlab.example.com", "gitlab/basic"),
        ];
        let anthropic = |secret| ("api.anthropic.com", secret);
        let openai = ("api.openai.com", "openai/api-key");
        for (kind, models) in [
            (Some(AgentType::ClaudeCode), vec![anthropic("claude/token")]),
            (
                Some(AgentType::OpenCode),
                vec![anthropic("anthropic/api-key"), openai],
            ),
            (Some(AgentType::Codex), vec![openai]),
            (
                Some(AgentType::Pi),
                vec![anthropic("anthropic/api-key"), openai],
            ),
            (None, vec![]),
        ] {
            let credentials = granted(kind.as_ref(), &list);
            let p = policy(
                "a",
                Inputs {
                    settings: &s,
                    credentials: &credentials,
                    agent: &agent,
                },
            )
            .unwrap();
            let mut sent: Vec<(String, String)> = p
                .rules
                .iter()
                .filter_map(|r| r.https.as_ref())
                .flat_map(|rule| {
                    headers(rule)
                        .into_iter()
                        .map(|(_, _, uri)| (rule.hostnames[0].clone(), uri))
                })
                .collect();
            let mut want: Vec<(String, String)> = git
                .iter()
                .chain(&models)
                .map(|(host, secret)| {
                    (
                        host.to_string(),
                        format!("ate-secret://k8s.io/default/s/{secret}"),
                    )
                })
                .collect();
            sent.sort();
            want.sort();
            assert_eq!(sent, want, "{kind:?}");
            for allowed in [
                "docs.example.com",
                "*.example.com",
                "*.anthropic.com",
                "console.anthropic.com",
                "*.github.com",
                "files.openai.com",
                "gitlab.example.org",
                "registry.npmjs.org",
            ] {
                let rule = rule(&p, allowed).unwrap_or_else(|| panic!("{allowed} is allowed"));
                assert!(headers(rule).is_empty(), "{allowed} is sent nothing");
            }
        }
    }
}

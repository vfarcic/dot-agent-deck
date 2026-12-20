//! PRD #2662 M9b: `cluster-deck owner-commands`, the Substrate owner's step
//! for one deck, printed with its names filled in.
//!
//! Five things a Substrate owner does, not the chart, because only Substrate's
//! global owner role can create an atespace and the deck never gets owner
//! rights:
//!
//! 1. create the atespace `dot-agent-deck-<id>`;
//! 2. give the deck's account the editor role on it;
//! 3. add the deck's SPIFFE ID to the router's allow-list, keeping the others;
//! 4. let that atespace use the namespaces its credential Secrets are in;
//! 5. let the deck read that one grant, which its connection check reads.
//!
//! The commands use `kubectl` and Substrate's `kubectl ate`, each naming the
//! context, and each can be run again safely by one person at a time: a step
//! already done is skipped or rewritten to the same thing. kubectl alone
//! cannot make a guard and its change one step, so two runs at once can both
//! make the change; for step 3 that lists the deck's ID twice, which the
//! router treats as once. Nothing here runs them; the id and the credentials
//! list the deck was installed with come from its objects in the cluster, read
//! through the user's `kubectl`.

use super::{Target, existing_deck_id, shell_quote, spiffe_id, workload_name};
use crate::substrate::cluster_deck::INSTALL_FILE;
use crate::substrate::credential_list::CredentialList;

/// Where Substrate is installed.
pub const SUBSTRATE_NAMESPACE: &str = "ate-system";
/// The router's Deployment, and its container (the first).
pub const ROUTER: &str = "atenet-router";
/// The router's flag that allows one more identity; it may be repeated, and
/// each takes a comma-separated list.
pub const ALLOW_FLAG: &str = "--ingress-allowed-spiffe-ids";
/// The credential provider's grants of Secret namespaces to atespaces.
pub const NAMESPACE_POLICY: &str = "k8s-credential-provider-namespace-policy";
/// The credential provider, restarted to read a changed grant.
pub const CREDENTIAL_PROVIDER: &str = "k8s-credential-provider";

/// Look the deck up and print its owner's commands.
pub fn run(target: Target) -> Result<String, String> {
    let target = target.validated()?;
    let id = existing_deck_id(&target)?.ok_or_else(|| {
        format!(
            "namespace {} has no deck named {}. Run `dot-agent-deck cluster-deck prepare {} --namespace {} --name {} …` first.",
            target.namespace,
            target.name,
            target.cluster_flags(),
            target.namespace,
            target.name
        )
    })?;
    let installed = installed_credentials(&target, &id)?;
    Ok(commands(&target, &id, installed.as_ref()))
}

/// The credentials list deck `id` was installed with, from its install
/// ConfigMap; `None` when the deck is not installed yet.
fn installed_credentials(target: &Target, id: &str) -> Result<Option<CredentialList>, String> {
    let map = format!("{}-install", workload_name(id));
    let text = target
        .kubectl()
        .run(
            &[
                "get".into(),
                "configmap".into(),
                map.clone(),
                format!("--namespace={}", target.namespace),
                "--ignore-not-found".into(),
                format!(
                    "--output=jsonpath={{.data.{}}}",
                    INSTALL_FILE.replace('.', "\\.")
                ),
            ],
            None,
        )
        .map_err(|e| format!("reading the deck's ConfigMap {map} failed: {e}"))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    CredentialList::from_install_file(&text)
        .map(Some)
        .map_err(|why| format!("the deck's ConfigMap {map} could not be read: {why}"))
}

/// The commands for deck `id` of `target`, installed with `credentials`;
/// `None` when it is not installed yet.
pub fn commands(target: &Target, id: &str, credentials: Option<&CredentialList>) -> String {
    let flags = target.cluster_flags();
    let atespace = workload_name(id);
    let account = format!(
        "system:serviceaccount:{}:{}",
        target.namespace,
        workload_name(id)
    );
    let spiffe = spiffe_id(&target.namespace, id);
    let ate = format!("kubectl ate {flags}");
    let kubectl = format!("kubectl {flags} --namespace {SUBSTRATE_NAMESPACE}");
    let policy = format!(
        "printf '%s\\n' 'metadata:' '  name: default' 'bindings:' '- role: editor' '  members:' {}",
        shell_quote(&format!("  - user:{account}"))
    );
    let patch = format!(
        r#"[{{"op":"add","path":"/spec/template/spec/containers/0/args/-","value":"{ALLOW_FLAG}={spiffe}"}}]"#
    );
    let read = format!("{atespace}-policy-read");
    let mut text = format!(
        "# The Substrate owner's step for deck {name} (id {id}) in namespace {ns}, on context {ctx}.\n\
         # A Substrate owner runs these. Each can be run again safely, by one person at a time:\n\
         # two runs at once can both pass a guard, and step 3 then lists the deck's ID twice,\n\
         # which the router treats as once. If your Substrate identity is not the default\n\
         # one, add --token-file <file> to each `kubectl ate`.\n\n",
        name = target.name,
        ns = target.namespace,
        ctx = shell_quote(&target.context),
    );
    text.push_str(&format!(
        "# 1. The deck's atespace.\n{ate} get atespace {atespace} >/dev/null 2>&1 || {ate} create atespace {atespace}\n\n"
    ));
    text.push_str(&format!(
        "# 2. The editor role on it for the deck's account. (`get` succeeds with no policy, so the\n#    guard looks for the deck's account in it; a policy without it is refused by `create`.)\n{ate} get access-policy -a {atespace} --output yaml 2>/dev/null | grep -qF {} || {policy} | {ate} create access-policy -a {atespace} -f -\n\n",
        shell_quote(&format!("user:{account}")),
    ));
    text.push_str(&format!(
        "# 3. Let the deck through the router, keeping the identities already allowed. The guard\n\
         #    looks for the deck's SPIFFE ID as a whole value of the allow-list flag, given alone\n\
         #    or in a comma-separated list.\n\
         {kubectl} get deployment {ROUTER} --output 'jsonpath={{range .spec.template.spec.containers[0].args[*]}}{{@}}{{\"\\n\"}}{{end}}' | sed -n 's/^{ALLOW_FLAG}=//p' | tr ',' '\\n' | grep -qxF {} || {kubectl} patch deployment {ROUTER} --type json --patch {}\n\n",
        shell_quote(&spiffe),
        shell_quote(&patch),
    ));
    let namespaces = credentials.map(CredentialList::namespaces);
    let grant = match &namespaces {
        Some(namespaces) if namespaces.is_empty() => {
            "# 4. Nothing: the deck was installed with no credentials.\n\n".to_string()
        }
        known => {
            let (why, listed) = match known {
                Some(namespaces) => {
                    let listed = namespaces.join(", ");
                    (
                        format!("Let the deck's atespace use the Secrets in {listed}"),
                        listed,
                    )
                }
                None => (
                    "The deck is not installed yet; install it first to have its Secrets'\n\
                     #    namespaces filled in here. With no credentials, skip this. Otherwise"
                        .to_string(),
                    "<the Secrets' namespaces>".to_string(),
                ),
            };
            format!(
                "# 4. {why}: add\n\
                 #      - atespace: {atespace}\n\
                 #        allowedNamespaces: [{listed}]\n\
                 #    under policies: in namespace-policy.yaml (keep what is there), then restart the provider.\n\
                 {kubectl} edit configmap {NAMESPACE_POLICY}\n\
                 {kubectl} rollout restart deployment/{CREDENTIAL_PROVIDER}\n\n"
            )
        }
    };
    text.push_str(&grant);
    text.push_str(&format!(
        "# 5. Let the deck read that grant, which its connection check reads.\n\
         {kubectl} create role {read} --verb get --resource configmaps --resource-name {NAMESPACE_POLICY} --dry-run=client --output yaml | kubectl {flags} apply --filename -\n\
         {kubectl} create rolebinding {read} --role {read} --serviceaccount {}:{} --dry-run=client --output yaml | kubectl {flags} apply --filename -\n",
        target.namespace,
        workload_name(id),
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command names the context, and the kubeconfig when one was
    /// given, and carries the deck's own names.
    #[test]
    fn every_command_names_the_context_and_the_decks_names() {
        let target = Target {
            kubeconfig: Some("/home/me/.kube/work config".into()),
            context: "arn:aws:eks:eu-west-1:1:cluster/team".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        };
        let text = commands(&target, "k7m2q4xa", None);
        let commands: Vec<&str> = text
            .lines()
            .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
            .collect();
        assert_eq!(commands.len(), 7, "{text}");
        for command in &commands {
            for part in command.split(" | ").flat_map(|p| p.split(" || ")) {
                if part.starts_with("kubectl ") {
                    assert!(
                        part.contains("--context arn:aws:eks:eu-west-1:1:cluster/team")
                            && part.contains("--kubeconfig '/home/me/.kube/work config'"),
                        "{part}"
                    );
                }
            }
        }
        for needle in [
            "create atespace dot-agent-deck-k7m2q4xa",
            "user:system:serviceaccount:team-a:dot-agent-deck-k7m2q4xa",
            "--ingress-allowed-spiffe-ids=spiffe://cluster.local/ns/team-a/sa/dot-agent-deck-k7m2q4xa",
            "grep -qxF spiffe://cluster.local/ns/team-a/sa/dot-agent-deck-k7m2q4xa",
            "get access-policy -a dot-agent-deck-k7m2q4xa --output yaml 2>/dev/null | grep -qF user:system:serviceaccount:team-a:dot-agent-deck-k7m2q4xa ||",
            "- atespace: dot-agent-deck-k7m2q4xa",
            "--serviceaccount team-a:dot-agent-deck-k7m2q4xa",
            "--resource-name k8s-credential-provider-namespace-policy",
        ] {
            assert!(text.contains(needle), "{needle}:\n{text}");
        }
        let list = crate::substrate::credential_list::listed(&[
            ("anthropic", "dad-secrets/anthropic/api-key"),
            ("openai", "dad-secrets/openai/api-key"),
            ("git:github.com", "team-a/github"),
        ]);
        let with = super::commands(&target, "k7m2q4xa", Some(&list));
        assert!(
            with.contains("allowedNamespaces: [dad-secrets, team-a]"),
            "{with}"
        );
        let none = super::commands(&target, "k7m2q4xa", Some(&CredentialList::default()));
        assert!(
            none.contains("installed with no credentials") && !none.contains("edit configmap"),
            "{none}"
        );
    }
}

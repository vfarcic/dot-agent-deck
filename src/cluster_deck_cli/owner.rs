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
pub use crate::substrate::check::NAMESPACE_POLICY;
pub use crate::substrate::control::SYSTEM_NAMESPACE as SUBSTRATE_NAMESPACE;
use crate::substrate::credential_list::CredentialList;

/// The router's Deployment, and its container (the first).
pub const ROUTER: &str = "atenet-router";
/// The router's flag that allows one more identity; it may be repeated, and
/// each takes a comma-separated list.
pub const ALLOW_FLAG: &str = "--ingress-allowed-spiffe-ids";
/// The credential provider, restarted to read a changed grant.
pub const CREDENTIAL_PROVIDER: &str = "k8s-credential-provider";

/// Look the deck up and print its owner's commands.
pub fn run(target: Target) -> Result<String, String> {
    let target = target.validated()?;
    let id = existing_deck_id(&target)?.ok_or_else(|| {
        let shown = target.shown();
        format!(
            "namespace {} has no deck named {}. Run `dot-agent-deck cluster-deck prepare {} --namespace {} --name {} …` first.",
            shown.namespace,
            shown.name,
            target.cluster_flags(),
            shown.namespace,
            shown.name
        )
    })?;
    let installed = super::credentials::installed(&target, &id)?;
    Ok(commands(&target, &id, installed.as_ref()))
}

/// The comment line that says what to do with a hidden part of `target`, or
/// nothing.
fn hidden_line(target: &Target) -> String {
    target
        .hidden_note()
        .map(|note| format!("# {note}\n"))
        .unwrap_or_default()
}

/// The commands for deck `id` of `target`, installed with `credentials`;
/// `None` when it is not installed yet. They are text to show: a part the
/// deck list hides is hidden in them ([`Target::shown`]).
pub fn commands(target: &Target, id: &str, credentials: Option<&CredentialList>) -> String {
    let hidden = hidden_line(target);
    let target = &target.shown();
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
         # one, add --token-file <file> to each `kubectl ate`.\n{hidden}\n",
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

/// PRD #2662 M9e: `owner-commands --remove`: what a Substrate owner runs
/// once deck `name` of `target` is removed, or to finish a removal by hand.
pub fn run_remove(target: Target) -> Result<String, String> {
    let target = target.validated()?;
    let id = existing_deck_id(&target)?.ok_or_else(|| {
        format!(
            "namespace {} has no deck named {} that this computer can read. The commands need its id: remove it from DOT Deck, which prints them.",
            crate::deck_list::shown_field(&target.namespace),
            crate::deck_list::shown_field(&target.name)
        )
    })?;
    let installed = super::credentials::installed(&target, &id)?;
    Ok(remove_commands(&target, &id, installed.as_ref()))
}

/// The commands that undo the Substrate owner's step for deck `id` of
/// `target`, once the deck deleted its sandboxes: list what is left, delete
/// the atespace (which Substrate refuses while a sandbox or a template's
/// snapshot is in it, so that proves none was left), and take back the rest.
/// `credentials` names the Secrets' namespaces the grant lists, when known.
/// Text to show, as [`commands`] is.
pub fn remove_commands(target: &Target, id: &str, credentials: Option<&CredentialList>) -> String {
    let hidden = hidden_line(target);
    let target = &target.shown();
    let flags = target.cluster_flags();
    let atespace = workload_name(id);
    let spiffe = spiffe_id(&target.namespace, id);
    let ate = format!("kubectl ate {flags}");
    let kubectl = format!("kubectl {flags} --namespace {SUBSTRATE_NAMESPACE}");
    let read = format!("{atespace}-policy-read");
    let mut text = format!(
        "# Undo the Substrate owner's step for deck {name} (id {id}) in namespace {ns}, on context {ctx}.\n\
         # A Substrate owner runs these. Until they run, a copied token of the deck's works until it\n\
         # expires (an hour at most for the control API).\n{hidden}\n",
        name = target.name,
        ns = target.namespace,
        ctx = shell_quote(&target.context),
    );
    text.push_str(
        "# First check that no other deck uses this atespace: step 1 lists its sandboxes. If another deck\n\
         # does, delete none that is not this deck's, and leave out steps 2 and 4, which are for the\n\
         # whole atespace. If nothing uses what is left, delete the sandboxes, then the templates.\n\n",
    );
    text.push_str(&format!(
        "# 1. What is left in its atespace. Delete a sandbox with: {ate} delete actor <name> -a {atespace}\n\
         {ate} get actors -a {atespace}\n\
         {ate} get actor-templates -a {atespace}\n\n"
    ));
    text.push_str(&format!(
        "# 2. The atespace. Substrate refuses this while a sandbox or a template's snapshot is in it,\n\
         #    so it succeeding also proves that nothing was left.\n\
         {ate} delete atespace {atespace}\n\n"
    ));
    text.push_str(&format!(
        "# 3. Take the deck out of the router's allow-list: remove {spiffe} from the value of\n\
         #    {ALLOW_FLAG}, keeping the other identities.\n\
         {kubectl} edit deployment {ROUTER}\n\n"
    ));
    let grant = match credentials.map(CredentialList::namespaces) {
        Some(namespaces) if namespaces.is_empty() => {
            "# 4. Nothing: the deck had no credentials.\n\n".to_string()
        }
        _ => format!(
            "# 4. Remove the entry for atespace {atespace} under policies: in namespace-policy.yaml, then\n\
             #    restart the provider.\n\
             {kubectl} edit configmap {NAMESPACE_POLICY}\n\
             {kubectl} rollout restart deployment/{CREDENTIAL_PROVIDER}\n\n"
        ),
    };
    text.push_str(&grant);
    text.push_str(&format!(
        "# 5. The role that let the deck read that grant.\n\
         {kubectl} delete rolebinding {read} --ignore-not-found\n\
         {kubectl} delete role {read} --ignore-not-found\n"
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the deck list hides is hidden in the owner's commands too, each
    /// with a line saying to put in the saved value; the rest is as saved.
    #[test]
    fn a_part_that_looks_like_a_credential_is_hidden_in_the_commands() {
        const TOKEN: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        let target = Target {
            kubeconfig: Some(format!("/home/me/{TOKEN}/config").into()),
            context: format!("prod:{TOKEN}"),
            namespace: "team-a".into(),
            name: format!("demo.{TOKEN}"),
        };
        for text in [
            commands(&target, "k7m2q4xa", None),
            remove_commands(&target, "k7m2q4xa", None),
        ] {
            assert!(!text.contains("glpat-"), "{text}");
            assert!(
                text.contains("--context '(hidden: it looks like a credential)'"),
                "{text}"
            );
            assert_eq!(
                text.matches("put in the value you saved for this deck")
                    .count(),
                1,
                "{text}"
            );
            assert!(text.contains("in namespace team-a"), "{text}");
        }
        for text in [target.owner_command(), target.add_command()] {
            assert!(!text.contains("glpat-"), "{text}");
        }
    }

    /// The removal's commands name the context and the deck's atespace, list
    /// what is left before the atespace is deleted, and take back the rest.
    #[test]
    fn the_removal_commands_list_then_delete_the_atespace() {
        let target = Target {
            kubeconfig: None,
            context: "kind-dot".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
        };
        let text = remove_commands(&target, "k7m2q4xa", None);
        let list = text
            .find("get actors -a dot-agent-deck-k7m2q4xa")
            .expect(&text);
        let delete = text
            .find("delete atespace dot-agent-deck-k7m2q4xa")
            .expect(&text);
        assert!(list < delete, "{text}");
        for needle in [
            "kubectl ate --context kind-dot get actor-templates -a dot-agent-deck-k7m2q4xa",
            "remove spiffe://cluster.local/ns/team-a/sa/dot-agent-deck-k7m2q4xa",
            "edit configmap k8s-credential-provider-namespace-policy",
            "delete role dot-agent-deck-k7m2q4xa-policy-read",
        ] {
            assert!(text.contains(needle), "{needle}:\n{text}");
        }
        // The deck may be gone by now, and nobody left to say what it kept.
        let shared = text.find("another deck").expect(&text);
        assert!(shared < list, "{text}");
        let warned = &text[shared..list];
        assert!(warned.contains("leave out steps 2 and 4"), "{text}");
        let none = remove_commands(&target, "k7m2q4xa", Some(&CredentialList::default()));
        assert!(
            none.contains("had no credentials") && !none.contains("edit configmap"),
            "{none}"
        );
    }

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

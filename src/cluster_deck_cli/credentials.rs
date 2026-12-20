//! PRD #2662 M9c: the deck's credentials list
//! ([`crate::substrate::credential_list`]) as the cluster commands check it:
//! one line for each row, with whether its Secret holds the keys the row needs
//! and, for an installed deck, whether the deck may use it.
//!
//! The deck itself never reads a Secret: Substrate's credential provider does,
//! for the namespaces its policy allows the deck's atespace. That is what the
//! lines mean by "may use". `kubectl` prints a Secret's key names here and no
//! value, and nothing it says about a Secret is repeated.

use std::collections::BTreeSet;

use super::{Kubectl, KubectlError, Line, Target, workload_name};
use crate::substrate::check::{
    GrantFinding, NAMESPACE_POLICY, NAMESPACE_POLICY_KEY, PieceState, granted_namespaces,
};
use crate::substrate::cluster_deck::INSTALL_FILE;
use crate::substrate::control::SYSTEM_NAMESPACE;
use crate::substrate::credential_list::{CredentialList, CredentialRow};

const TITLE: &str = "Credentials";

/// The list deck `id` was installed with, from its install ConfigMap; `None`
/// when the deck is not installed yet.
pub fn installed(target: &Target, id: &str) -> Result<Option<CredentialList>, String> {
    let map = format!("{}-install", workload_name(id));
    let text = config_map(&target.kubectl(), &map, &target.namespace, INSTALL_FILE)
        .map_err(|e| format!("reading the deck's ConfigMap {map} failed: {e}"))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    CredentialList::from_install_file(&text)
        .map(Some)
        .map_err(|why| format!("the deck's ConfigMap {map} could not be read: {why}"))
}

/// The lines for `rows` a person wants to install a deck with. A Secret that
/// is not there is a warning: it can still be created.
pub(super) fn wanted(kubectl: &Kubectl, list: &CredentialList) -> Vec<Line> {
    list.rows()
        .iter()
        .map(|row| line(kubectl, list, row, PieceState::Warn, None))
        .collect()
}

/// The lines for the list deck `id` was installed with.
pub(super) fn installed_lines(kubectl: &Kubectl, target: &Target, id: &str) -> Vec<Line> {
    let one = |state, message: String| vec![Line::new(state, TITLE, message)];
    let list = match installed(target, id) {
        Ok(Some(list)) => list,
        Ok(None) => {
            return one(
                PieceState::Fail,
                format!(
                    "the ConfigMap {}-install, which holds the list, does not exist",
                    workload_name(id)
                ),
            );
        }
        Err(why) => return one(PieceState::Fail, why),
    };
    if list.rows().is_empty() {
        return one(
            PieceState::Info,
            "the deck was installed with no credentials, so its agents get no model key and no git token from it"
                .into(),
        );
    }
    let grant = grant(kubectl, &workload_name(id));
    let owner = format!(
        "dot-agent-deck cluster-deck owner-commands {} --namespace {} --name {}",
        target.cluster_flags(),
        target.namespace,
        target.name
    );
    list.rows()
        .iter()
        .map(|row| {
            line(
                kubectl,
                &list,
                row,
                PieceState::Fail,
                Some((&grant, &owner)),
            )
        })
        .collect()
}

/// One row's line. `absent` is the state of a Secret or key that is not
/// there; `grant` is what was learned of the deck's access, with the command
/// that prints the Substrate owner's step.
fn line(
    kubectl: &Kubectl,
    list: &CredentialList,
    row: &CredentialRow,
    absent: PieceState,
    grant: Option<(&GrantFinding, &str)>,
) -> Line {
    let (namespace, name, keys) = row.keys();
    let secret = format!("{namespace}/{name}");
    let mut remedy = None;
    let (mut state, held) = match key_names(kubectl, namespace, name) {
        Ok(None) => (absent, format!("the Secret {secret} does not exist")),
        Ok(Some(there)) => {
            let missing: Vec<&str> = keys
                .iter()
                .copied()
                .filter(|key| !there.contains(*key))
                .collect();
            if missing.is_empty() {
                (PieceState::Pass, "its Secret holds it".to_string())
            } else {
                (
                    absent,
                    format!("the Secret {secret} has no key {}", missing.join(" or ")),
                )
            }
        }
        Err(KubectlError::Missing) => (PieceState::Fail, KubectlError::Missing.to_string()),
        Err(e) if e.is_forbidden() => (
            PieceState::Info,
            format!("your account may not read the Secret {secret}, so it is not checked"),
        ),
        // About a Secret, so nothing kubectl said is repeated.
        Err(_) => (
            PieceState::Info,
            format!("the Secret {secret} could not be read, so it is not checked"),
        ),
    };
    if state == absent {
        remedy = Some(
            "Create it with kubectl create secret, as `dot-agent-deck docs substrate-credentials` says"
                .to_string(),
        );
    }
    let may = match grant {
        None => None,
        Some((GrantFinding::Allowed(allowed), _)) if allowed.iter().any(|n| n == namespace) => {
            Some("the deck may use it".to_string())
        }
        Some((GrantFinding::Allowed(_), owner)) => {
            if state != PieceState::Fail {
                state = PieceState::Warn;
            }
            let step = format!("A Substrate owner runs the commands {owner} prints");
            remedy = Some(match remedy {
                Some(first) => format!("{first}. {step}"),
                None => step,
            });
            Some(format!(
                "the deck may not use Secrets in {namespace} until the Substrate owner's step is done"
            ))
        }
        Some((GrantFinding::Unreadable(_) | GrantFinding::NotChecked(_), _)) => {
            if state == PieceState::Pass {
                state = PieceState::Info;
            }
            Some(format!(
                "whether the deck may use it is not checked, since the ConfigMap {SYSTEM_NAMESPACE}/{NAMESPACE_POLICY} could not be read"
            ))
        }
    };
    let found: Vec<String> = std::iter::once(held).chain(may).collect();
    let line = Line::new(
        state,
        TITLE,
        format!("{}: {}", list.describe(row), found.join("; ")),
    );
    match remedy {
        Some(remedy) => line.remedy(remedy),
        None => line,
    }
}

/// The names of the keys of a Secret, or `None` when it does not exist.
fn key_names(
    kubectl: &Kubectl,
    namespace: &str,
    name: &str,
) -> Result<Option<BTreeSet<String>>, KubectlError> {
    const TEMPLATE: &str = "--output=go-template=there{{\"\\n\"}}{{range $key, $value := .data}}{{$key}}{{\"\\n\"}}{{end}}";
    let said = kubectl.run(
        &[
            "get".into(),
            "secret".into(),
            name.into(),
            format!("--namespace={namespace}"),
            "--ignore-not-found".into(),
            TEMPLATE.into(),
        ],
        None,
    )?;
    let mut lines = said.lines();
    Ok(lines.next().map(|_| lines.map(str::to_string).collect()))
}

/// The namespaces `atespace` may use Secrets from.
fn grant(kubectl: &Kubectl, atespace: &str) -> GrantFinding {
    config_map(
        kubectl,
        NAMESPACE_POLICY,
        SYSTEM_NAMESPACE,
        NAMESPACE_POLICY_KEY,
    )
    .map_err(|e| e.to_string())
    .and_then(|policy| granted_namespaces(&policy, atespace))
    .map_or_else(GrantFinding::Unreadable, GrantFinding::Allowed)
}

/// The value of `key` in the ConfigMap `name`; empty when there is none.
fn config_map(
    kubectl: &Kubectl,
    name: &str,
    namespace: &str,
    key: &str,
) -> Result<String, KubectlError> {
    kubectl.run(
        &[
            "get".into(),
            "configmap".into(),
            name.into(),
            format!("--namespace={namespace}"),
            "--ignore-not-found".into(),
            format!("--output=jsonpath={{.data.{}}}", key.replace('.', "\\.")),
        ],
        None,
    )
}

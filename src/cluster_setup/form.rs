//! The settings screen's fields: what each is called, its default, and the
//! check each value goes through before anything runs.
//!
//! A refusal names the field and never repeats the value, since a value typed
//! into the wrong field may be a credential; the field itself keeps what was
//! typed. The checks are the cluster commands' own
//! ([`crate::cluster_deck_cli::checked`]), so the form refuses exactly what
//! `check` and `prepare` would.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cluster_deck_cli::check::CheckOptions;
use crate::cluster_deck_cli::prepare::{PrepareOptions, storage_class};
use crate::cluster_deck_cli::{MAX_NAME, Target, checked, dns_label};
use crate::substrate::credential_list::{CredentialList, typed_reference};

/// The namespace a new deck goes in unless the user names another; it is
/// created when it is missing.
pub const DEFAULT_NAMESPACE: &str = "dot-agent-deck";

/// One field of the settings screen, in the order both clients show them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Kubeconfig,
    /// A context of the kubeconfig.
    Cluster,
    Namespace,
    Name,
    Cpu,
    Memory,
    StorageClass,
    Credentials,
}

impl Field {
    /// Every field, in the screen's order.
    pub const ALL: [Field; 8] = [
        Field::Kubeconfig,
        Field::Cluster,
        Field::Namespace,
        Field::Name,
        Field::Cpu,
        Field::Memory,
        Field::StorageClass,
        Field::Credentials,
    ];

    /// What both clients call it.
    pub fn label(self) -> &'static str {
        match self {
            Field::Kubeconfig => "Kubeconfig",
            Field::Cluster => "Cluster",
            Field::Namespace => "Namespace",
            Field::Name => "Deck name",
            Field::Cpu => "Agent CPU",
            Field::Memory => "Agent memory",
            Field::StorageClass => "Storage class",
            Field::Credentials => "Credentials",
        }
    }

    /// What an empty field means, shown in it while it is empty.
    pub fn placeholder(self) -> &'static str {
        match self {
            Field::Kubeconfig => "kubectl's default: KUBECONFIG, else ~/.kube/config",
            Field::Cluster => "a context of the kubeconfig",
            Field::Namespace => "created if it is missing",
            Field::Name => "such as team-deck",
            Field::Cpu => "such as 2",
            Field::Memory => "such as 8Gi",
            Field::StorageClass => "the cluster's default",
            Field::Credentials => "none",
        }
    }

    /// Whether it sits under **Advanced**, folded until the user opens it.
    pub fn advanced(self) -> bool {
        matches!(self, Field::StorageClass | Field::Credentials)
    }
}

/// One row of the credentials list as typed: what it is for and its Secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialInput {
    /// `anthropic`, `claude-subscription`, `openai`, `git:<host>` or
    /// `custom:<host>`.
    pub purpose: String,
    /// `namespace/name/key`, or `namespace/name` for a git host; a custom
    /// row's other fields follow it, as `--credential` takes them.
    pub secret: String,
}

/// What a new credential row may be for, in the order a client offers them;
/// a git host other than github.com is typed after `git:`, and any other
/// key's after `custom:`.
pub const CREDENTIAL_PURPOSES: [&str; 4] = [
    "anthropic",
    "claude-subscription",
    "openai",
    "git:github.com",
];

/// What the user typed on the settings screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupForm {
    /// Empty for kubectl's own default.
    pub kubeconfig: String,
    pub context: String,
    pub namespace: String,
    pub name: String,
    pub cpu: String,
    pub memory: String,
    /// Empty for the cluster's default.
    pub storage_class: String,
    pub credentials: Vec<CredentialInput>,
}

impl Default for SetupForm {
    fn default() -> Self {
        Self {
            kubeconfig: String::new(),
            context: String::new(),
            namespace: DEFAULT_NAMESPACE.to_string(),
            name: String::new(),
            cpu: String::new(),
            memory: String::new(),
            storage_class: String::new(),
            credentials: Vec::new(),
        }
    }
}

/// Why one field's value cannot be used, in words that do not repeat it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub field: Field,
    /// The credential row, counted from 0, for a refusal of one row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<usize>,
    pub message: String,
}

impl Refusal {
    fn new(field: Field, message: impl Into<String>) -> Self {
        Self {
            field,
            row: None,
            message: message.into(),
        }
    }
}

impl SetupForm {
    /// The kubeconfig, or none for kubectl's own default.
    pub fn kubeconfig_path(&self) -> Option<PathBuf> {
        let path = self.kubeconfig.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    /// The storage class, or none for the cluster's default.
    fn storage_class(&self) -> Option<String> {
        let class = self.storage_class.trim();
        (!class.is_empty()).then(|| class.to_string())
    }

    /// The credential rows as the cluster commands take them, `FOR=REF`.
    pub fn credential_flags(&self) -> Vec<String> {
        self.credentials
            .iter()
            .map(|row| format!("{}={}", row.purpose.trim(), typed_reference(&row.secret)))
            .collect()
    }

    /// Where the deck goes, as every cluster command is told.
    pub fn target(&self) -> Target {
        Target {
            kubeconfig: self.kubeconfig_path(),
            context: self.context.trim().to_string(),
            namespace: self.namespace.trim().to_string(),
            name: self.name.trim().to_string(),
        }
    }

    /// Each field that cannot be used, and why; empty when the check may run.
    /// The size is not needed to check, so it is refused only when it was
    /// typed and is wrong.
    pub fn check_refusals(&self) -> Vec<Refusal> {
        let mut refused = Vec::new();
        let mut refuse = |field: Field, result: Result<(), String>| {
            if let Err(why) = result {
                refused.push(Refusal::new(field, why));
            }
        };
        if let Some(path) = self.kubeconfig_path() {
            refuse(
                Field::Kubeconfig,
                checked(&path.to_string_lossy(), |_| Ok(())),
            );
        }
        refuse(
            Field::Cluster,
            required(&self.context, "choose a context of your kubeconfig")
                .and_then(|context| checked(context, |_| Ok(()))),
        );
        refuse(
            Field::Namespace,
            required(&self.namespace, "give the namespace the deck goes in")
                .and_then(|namespace| checked(namespace, |v| dns_label(v, 63))),
        );
        refuse(
            Field::Name,
            required(&self.name, "give the deck a name")
                .and_then(|name| checked(name, |v| dns_label(v, MAX_NAME))),
        );
        for (field, key, value) in [
            (Field::Cpu, "size.cpu", &self.cpu),
            (Field::Memory, "size.memory", &self.memory),
        ] {
            if !value.trim().is_empty() {
                refuse(field, size(key, value.trim()));
            }
        }
        if let Some(class) = self.storage_class() {
            refuse(
                Field::StorageClass,
                checked(&class, |v| storage_class(v, &self.target())),
            );
        }
        refused.extend(self.credential_refusals());
        refused
    }

    /// [`Self::check_refusals`], and a size is needed too: what Install
    /// checks before it runs anything.
    pub fn install_refusals(&self) -> Vec<Refusal> {
        let mut refused = self.check_refusals();
        for (field, value, what) in [
            (
                Field::Cpu,
                &self.cpu,
                "give the CPU an agent gets, such as 2",
            ),
            (
                Field::Memory,
                &self.memory,
                "give the memory an agent gets, such as 8Gi",
            ),
        ] {
            if value.trim().is_empty() {
                refused.push(Refusal::new(field, what));
            }
        }
        refused.sort_by_key(|r| Field::ALL.iter().position(|f| *f == r.field));
        refused
    }

    /// Each credential row that cannot be used, then the list as a whole
    /// (the same host twice, say).
    fn credential_refusals(&self) -> Vec<Refusal> {
        let flags = self.credential_flags();
        let mut refused: Vec<Refusal> = flags
            .iter()
            .enumerate()
            .filter_map(|(i, flag)| {
                let why = CredentialList::from_flags(std::slice::from_ref(flag)).err()?;
                Some(Refusal {
                    field: Field::Credentials,
                    row: Some(i),
                    message: row_words(&why),
                })
            })
            .collect();
        if refused.is_empty()
            && let Err(why) = CredentialList::from_flags(&flags)
        {
            refused.push(Refusal::new(Field::Credentials, row_words(&why)));
        }
        refused
    }

    /// What `check` is asked, or the fields that stop it.
    pub fn check_options(
        &self,
        allow_unknown_substrate_version: bool,
    ) -> Result<CheckOptions, Vec<Refusal>> {
        let refused = self.check_refusals();
        if !refused.is_empty() {
            return Err(refused);
        }
        Ok(CheckOptions {
            target: self.target(),
            storage_class: self.storage_class(),
            credentials: self.credential_flags(),
            allow_unknown_substrate_version,
        })
    }

    /// What `prepare` is asked, writing the values to `values_file`, or the
    /// fields that stop it.
    pub fn prepare_options(
        &self,
        values_file: &Path,
        allow_unknown_substrate_version: bool,
    ) -> Result<PrepareOptions, Vec<Refusal>> {
        let refused = self.install_refusals();
        if !refused.is_empty() {
            return Err(refused);
        }
        Ok(PrepareOptions {
            target: self.target(),
            cpu: self.cpu.trim().to_string(),
            memory: self.memory.trim().to_string(),
            storage_class: self.storage_class(),
            credentials: self.credential_flags(),
            values_file: values_file.to_path_buf(),
            chart: None,
            allow_unknown_substrate_version,
        })
    }
}

/// The contexts of a kubeconfig, and the one it has as current.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contexts {
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
}

/// Refuse a kubeconfig path or a context that a cluster command would refuse
/// (a control character, a value that looks like a credential) before either
/// goes into kubectl's arguments. The refusal names the field, never the
/// value.
pub fn refuse_target(kubeconfig: Option<&Path>, context: Option<&str>) -> Result<(), String> {
    if let Some(path) = kubeconfig {
        checked(&path.to_string_lossy(), |_| Ok(()))
            .map_err(|why| format!("{}: {why}", Field::Kubeconfig.label()))?;
    }
    if let Some(context) = context {
        checked(context, |_| Ok(())).map_err(|why| format!("{}: {why}", Field::Cluster.label()))?;
    }
    Ok(())
}

/// The contexts of `kubeconfig` (kubectl's own default when none), read with
/// `kubectl config`, which reaches no cluster. A kubeconfig path the form
/// would refuse is refused first ([`refuse_target`]), so kubectl never runs
/// with it. A name that a cluster command would refuse (a control character,
/// a token) is left out, so the Cluster field offers only names it can use.
pub fn contexts(kubeconfig: Option<&Path>) -> Result<Contexts, String> {
    refuse_target(kubeconfig, None)?;
    let kubectl =
        crate::cluster_deck_cli::Kubectl::new(kubeconfig.map(Path::to_path_buf), String::new());
    let usable = |name: &str| !name.is_empty() && checked(name, |_| Ok(())).is_ok();
    let names = kubectl
        .run(
            &[
                "config".into(),
                "get-contexts".into(),
                "--output=name".into(),
            ],
            None,
        )
        .map_err(|e| e.to_string())?
        .lines()
        .map(str::trim)
        .filter(|name| usable(name))
        .map(String::from)
        .collect::<Vec<_>>();
    // No current context is not an error: the user chooses one.
    let current = kubectl
        .run(&["config".into(), "current-context".into()], None)
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| names.contains(name));
    Ok(Contexts { names, current })
}

/// `value` trimmed, or `missing` when there is nothing in it.
fn required<'a>(value: &'a str, missing: &str) -> Result<&'a str, String> {
    let value = value.trim();
    if value.is_empty() {
        Err(missing.to_string())
    } else {
        Ok(value)
    }
}

/// A CPU or memory size, by the deck's own setting rules.
fn size(key: &str, value: &str) -> Result<(), String> {
    checked(value, |v| {
        crate::substrate::settings::validate_value(key, v).map(|_| ())
    })
}

/// The credentials list's refusal, without the `credential N:` the command
/// line's numbering puts before it; the form names the row itself.
fn row_words(why: &str) -> String {
    match why.split_once(": ") {
        Some((head, rest)) if head.starts_with("credential ") => rest.to_string(),
        _ => why.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled() -> SetupForm {
        SetupForm {
            context: "kind-dot".into(),
            name: "team-deck".into(),
            cpu: "2".into(),
            memory: "8Gi".into(),
            ..SetupForm::default()
        }
    }

    #[test]
    fn a_filled_form_has_nothing_refused_and_the_namespace_defaults() {
        let form = filled();
        assert_eq!(form.namespace, DEFAULT_NAMESPACE);
        assert!(form.install_refusals().is_empty());
        let options = form
            .prepare_options(Path::new("/x/values.yaml"), false)
            .unwrap();
        assert_eq!(options.target.namespace, DEFAULT_NAMESPACE);
        assert_eq!(options.storage_class, None);
        assert!(options.target.kubeconfig.is_none());
    }

    #[test]
    fn a_check_needs_no_size_but_install_does() {
        let form = SetupForm {
            cpu: String::new(),
            memory: String::new(),
            ..filled()
        };
        assert!(form.check_options(false).is_ok());
        let refused: Vec<Field> = form.install_refusals().iter().map(|r| r.field).collect();
        assert_eq!(refused, vec![Field::Cpu, Field::Memory]);
    }

    #[test]
    fn each_field_says_what_is_wrong_without_repeating_the_value() {
        let token = "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q";
        for (field, form) in [
            (
                Field::Name,
                SetupForm {
                    name: token.into(),
                    ..filled()
                },
            ),
            (
                Field::Namespace,
                SetupForm {
                    namespace: token.into(),
                    ..filled()
                },
            ),
            (
                Field::Cluster,
                SetupForm {
                    context: token.into(),
                    ..filled()
                },
            ),
            (
                Field::Kubeconfig,
                SetupForm {
                    kubeconfig: format!("/home/u/{token}"),
                    ..filled()
                },
            ),
            (
                Field::Memory,
                SetupForm {
                    memory: token.into(),
                    ..filled()
                },
            ),
            (
                Field::StorageClass,
                SetupForm {
                    storage_class: token.into(),
                    ..filled()
                },
            ),
            (
                Field::Credentials,
                SetupForm {
                    credentials: vec![CredentialInput {
                        purpose: "anthropic".into(),
                        secret: format!("keys/{token}/api-key"),
                    }],
                    ..filled()
                },
            ),
        ] {
            let refused = form.install_refusals();
            assert_eq!(refused.len(), 1, "{field:?}: {refused:?}");
            assert_eq!(refused[0].field, field);
            assert!(!refused[0].message.contains(token), "{refused:?}");
            assert!(
                !refused[0].message.contains("Nothing was run"),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn empty_required_fields_say_what_to_give() {
        let form = SetupForm {
            context: String::new(),
            name: " ".into(),
            namespace: String::new(),
            ..filled()
        };
        let refused = form.check_refusals();
        let fields: Vec<Field> = refused.iter().map(|r| r.field).collect();
        assert_eq!(fields, vec![Field::Cluster, Field::Namespace, Field::Name]);
        assert!(refused[2].message.contains("name"), "{refused:?}");
    }

    /// A kubeconfig path that a cluster command would refuse (a pasted key,
    /// a control character) stops the contexts lookup before kubectl is
    /// started with it, and the refusal names the field, not the value.
    #[test]
    fn the_contexts_lookup_refuses_a_kubeconfig_before_running_kubectl() {
        let token = "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q";
        for path in [
            format!("/home/u/{token}"),
            "/home/u/a\u{1b}[2Jb".to_string(),
        ] {
            let why = contexts(Some(Path::new(&path))).unwrap_err();
            assert!(why.starts_with("Kubeconfig: "), "{why}");
            assert!(!why.contains(token), "{why}");
            assert!(!why.contains('\u{1b}'), "{why:?}");
        }
    }

    #[test]
    fn a_credential_row_is_refused_by_its_row_and_the_list_as_a_whole() {
        let row = |purpose: &str, secret: &str| CredentialInput {
            purpose: purpose.into(),
            secret: secret.into(),
        };
        let form = SetupForm {
            credentials: vec![
                row("anthropic", "keys/anthropic/api-key"),
                row("gpt", "keys/openai/api-key"),
            ],
            ..filled()
        };
        let refused = form.check_refusals();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].row, Some(1));
        assert!(
            !refused[0].message.starts_with("credential "),
            "{refused:?}"
        );

        let twice = SetupForm {
            credentials: vec![
                row("openai", "keys/openai/api-key"),
                row("openai", "keys/other/api-key"),
            ],
            ..filled()
        };
        let refused = twice.check_refusals();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].row, None);

        let fine = SetupForm {
            credentials: vec![
                row("anthropic", "keys/anthropic/api-key"),
                row("git:github.com", "keys/github"),
            ],
            ..filled()
        };
        assert!(fine.check_refusals().is_empty());
        assert_eq!(
            fine.credential_flags(),
            vec![
                "anthropic=keys/anthropic/api-key".to_string(),
                "git:github.com=keys/github".to_string()
            ]
        );
    }
}

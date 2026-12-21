//! The sentences of **Add a deck** and **Change install settings** that both
//! clients show, beside the labels in [`super`].
//!
//! The TUI draws them from here; the desktop app reads them from a copy it
//! keeps beside its own code (`desktop/src/lib/cluster-setup-words.json`),
//! which a test of the desktop's Rust side compares with [`words`], so the two
//! cannot drift. A sentence that names a key (the TUI's `Esc`, `m`) is not
//! here: each client says how its own controls work.
//!
//! A `{name}`, `{path}` or `{seconds}` in a sentence is filled in by the
//! client.

use serde::Serialize;

/// What the cluster choice's agent does, under the agent picker.
pub const CLUSTER_AGENT_EXPLAINS: &str = "The agent asks which cluster, where, which credentials and what size, then runs the deck's commands, asking before each write.";
/// What the SSH choice's agent does, under the agent picker.
pub const SSH_AGENT_EXPLAINS: &str = "The agent asks for the machine's address, the user and a name, installs the deck there and adds it here.";
/// The command that starts the SSH agent on the user's own computer.
pub const SSH_SETUP_COMMAND: &str = "dot-agent-deck remote setup";
/// Said in place of starting the SSH agent from a client attached to a deck
/// elsewhere.
pub const SSH_ELSEWHERE: &str = "The agent that adds a deck on another machine runs on your own computer, where your ssh keys are, and this view is attached to a deck elsewhere. Run this in a terminal on your computer: dot-agent-deck remote setup";
/// Said when no agent the deck supports is installed on this computer.
pub const NO_AGENT_INSTALLED: &str = "No supported agent is installed on this computer, so none can be started. Install one (dot-agent-deck docs installation), or set it up by hand.";
/// What a field shows in place of a value that looks like a credential.
pub const NOT_SHOWN_CREDENTIAL: &str = "(not shown: it looks like a credential)";
/// The fold that holds the storage class and the credentials.
pub const ADVANCED: &str = "Advanced";
/// A found deck already registered here; `{name}` is its name here.
pub const ALREADY_HERE: &str = "It is already on this computer as {name}.";
/// A found deck whose labels are not a deck's.
pub const NOT_A_DECK: &str = "Its labels are not a deck's name and id, so it cannot be added.";
/// The found list while the cluster is being searched.
pub const FOUND_SEARCHING: &str = "… searching";
/// The found list before a cluster is chosen.
pub const FOUND_CHOOSE: &str = "choose a cluster to search it";
/// The found list when the cluster holds no deck.
pub const FOUND_NONE: &str = "none";
/// The lead of **Show the command**'s screen.
pub const SHOWN_LEAD: &str = "The namespace, the deck's keys and its values file are ready. Install the deck with this command, or commit the values file where your GitOps tool reads it:";
/// The values file's line on **Show the command**'s screen.
pub const SHOWN_VALUES_FILE: &str = "Values file: {path}";
/// Before the `remote add` command on **Show the command**'s screen.
pub const SHOWN_ADD: &str = "Once it runs, add it on this computer:";
/// Before the owner's command on **Show the command**'s screen.
pub const SHOWN_OWNER: &str = "and give a Substrate owner the commands this prints:";
/// The first line once a deck is added.
pub const ADDED: &str = "{name} is on this computer: dot-agent-deck connect {name} opens it.";
/// Before the first readiness answer.
pub const CHECKING_READINESS: &str = "Checking whether it is ready…";
/// Under readiness lines that do not all pass.
pub const CHECKED_AGAIN: &str = "Checked again every {seconds} seconds.";
/// While an install runs.
pub const INSTALLING: &str = "Installing…";
/// **Change install settings**' lead.
pub const INSTALL_SETTINGS_LEAD: &str = "The agents' default size is saved to the deck at once, for agents started afterwards. The other settings were set when the deck was installed and change only with the deck's install.";
/// The heading over the sizes on **Change install settings**.
pub const AGENT_SIZE: &str = "Agent size";
/// What **Ask an agent** says where it cannot start the agent itself: run
/// [`super::SETUP_COMMAND`] on the user's own computer.
pub const ASK_AGENT_ELSEWHERE: &str = "Run this in a terminal on your own computer, then tell the agent the deck and the size, such as \"give team-deck's agents 16Gi\":";
/// What **Ask an agent** says where it opens Add a deck on this computer, to
/// start the agent there.
pub const ASK_AGENT_HERE: &str = "Start the agent that adds a deck in a cluster on this computer, then tell it the deck and the size, such as \"give team-deck's agents 16Gi\".";

/// Every sentence both clients show, as the desktop app's copy holds them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Words {
    pub where_title: &'static str,
    pub where_ssh: &'static str,
    pub where_cluster: &'static str,
    pub by_hand: &'static str,
    pub settings_title: &'static str,
    pub found_title: &'static str,
    pub add: &'static str,
    pub check: &'static str,
    pub open_now: &'static str,
    pub change_install_settings: &'static str,
    pub ask_an_agent: &'static str,
    pub setup_command: &'static str,
    pub elsewhere: String,
    pub cluster_agent_explains: &'static str,
    pub ssh_agent_explains: &'static str,
    pub ssh_setup_command: &'static str,
    pub ssh_elsewhere: &'static str,
    pub no_agent_installed: &'static str,
    pub not_shown_credential: &'static str,
    pub advanced: &'static str,
    pub already_here: &'static str,
    pub not_a_deck: &'static str,
    pub found_searching: &'static str,
    pub found_choose: &'static str,
    pub found_none: &'static str,
    pub shown_lead: &'static str,
    pub shown_values_file: &'static str,
    pub shown_add: &'static str,
    pub shown_owner: &'static str,
    pub added: &'static str,
    pub checking_readiness: &'static str,
    pub checked_again: &'static str,
    pub installing: &'static str,
    pub install_settings_lead: &'static str,
    pub agent_size: &'static str,
    pub ask_agent_elsewhere: &'static str,
    pub ask_agent_here: &'static str,
    pub waiting_for_owner: &'static str,
    /// Each field's label and placeholder, in the screen's order.
    pub fields: Vec<FieldWords>,
    /// Each install step's label, in order.
    pub steps: Vec<StepWords>,
    /// Each install button's label.
    pub buttons: Vec<ButtonWords>,
    /// What a new credential row may be for.
    pub credential_purposes: Vec<&'static str>,
    pub default_namespace: &'static str,
}

/// One field's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldWords {
    pub field: super::form::Field,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub advanced: bool,
}

/// One install step's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepWords {
    pub step: super::install::Step,
    pub label: &'static str,
}

/// One install button's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ButtonWords {
    pub button: super::install::InstallButton,
    pub label: &'static str,
}

/// Every sentence and label, for the desktop app's copy.
pub fn words() -> Words {
    use super::form::{CREDENTIAL_PURPOSES, DEFAULT_NAMESPACE, Field};
    use super::install::{InstallButton, Step};
    Words {
        where_title: super::WHERE_TITLE,
        where_ssh: super::WHERE_SSH,
        where_cluster: super::WHERE_CLUSTER,
        by_hand: super::BY_HAND,
        settings_title: super::SETTINGS_TITLE,
        found_title: super::FOUND_TITLE,
        add: super::ADD,
        check: super::CHECK,
        open_now: super::OPEN_NOW,
        change_install_settings: super::CHANGE_INSTALL_SETTINGS,
        ask_an_agent: super::ASK_AN_AGENT,
        setup_command: super::SETUP_COMMAND,
        elsewhere: super::elsewhere_words(),
        cluster_agent_explains: CLUSTER_AGENT_EXPLAINS,
        ssh_agent_explains: SSH_AGENT_EXPLAINS,
        ssh_setup_command: SSH_SETUP_COMMAND,
        ssh_elsewhere: SSH_ELSEWHERE,
        no_agent_installed: NO_AGENT_INSTALLED,
        not_shown_credential: NOT_SHOWN_CREDENTIAL,
        advanced: ADVANCED,
        already_here: ALREADY_HERE,
        not_a_deck: NOT_A_DECK,
        found_searching: FOUND_SEARCHING,
        found_choose: FOUND_CHOOSE,
        found_none: FOUND_NONE,
        shown_lead: SHOWN_LEAD,
        shown_values_file: SHOWN_VALUES_FILE,
        shown_add: SHOWN_ADD,
        shown_owner: SHOWN_OWNER,
        added: ADDED,
        checking_readiness: CHECKING_READINESS,
        checked_again: CHECKED_AGAIN,
        installing: INSTALLING,
        install_settings_lead: INSTALL_SETTINGS_LEAD,
        agent_size: AGENT_SIZE,
        ask_agent_elsewhere: ASK_AGENT_ELSEWHERE,
        ask_agent_here: ASK_AGENT_HERE,
        waiting_for_owner: super::readiness::WAITING_FOR_OWNER,
        fields: Field::ALL
            .into_iter()
            .map(|field| FieldWords {
                field,
                label: field.label(),
                placeholder: field.placeholder(),
                advanced: field.advanced(),
            })
            .collect(),
        steps: Step::ALL
            .into_iter()
            .map(|step| StepWords {
                step,
                label: step.label(),
            })
            .collect(),
        buttons: [
            InstallButton::Install,
            InstallButton::InstallAnyway,
            InstallButton::ShowCommand,
        ]
        .into_iter()
        .map(|button| ButtonWords {
            button,
            label: button.label(),
        })
        .collect(),
        credential_purposes: CREDENTIAL_PURPOSES.to_vec(),
        default_namespace: DEFAULT_NAMESPACE,
    }
}

/// `template` with `{key}` replaced by `value`.
pub fn fill(template: &str, key: &str, value: &str) -> String {
    template.replace(&format!("{{{key}}}"), value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_is_filled_everywhere_it_names_the_key() {
        assert_eq!(
            fill(ADDED, "name", "team"),
            "team is on this computer: dot-agent-deck connect team opens it."
        );
        assert_eq!(
            fill(CHECKED_AGAIN, "seconds", "15"),
            "Checked again every 15 seconds."
        );
    }

    #[test]
    fn the_ssh_elsewhere_words_name_the_ssh_command() {
        assert!(SSH_ELSEWHERE.ends_with(SSH_SETUP_COMMAND));
        assert_eq!(words().fields.len(), super::super::form::Field::ALL.len());
    }
}

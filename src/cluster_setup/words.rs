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
pub const CLUSTER_AGENT_EXPLAINS: &str = "The agent asks which cluster, where, which credentials and what size, then runs the deck's commands; its brief has it ask you before each one that writes.";
/// What the SSH choice's agent does, under the agent picker.
pub const SSH_AGENT_EXPLAINS: &str = "The agent asks for the machine's address, the user and a name, installs the deck there and adds it here.";
/// The command that starts the SSH agent on the user's own computer.
pub const SSH_SETUP_COMMAND: &str = "dot-agent-deck remote setup";
/// Said in place of starting the SSH agent from a client attached to a deck
/// elsewhere.
pub const SSH_ELSEWHERE: &str = "The agent that adds a deck on another machine runs on your own computer, where your ssh keys are, and this view is attached to a deck elsewhere. Run this in a terminal on your computer: dot-agent-deck remote setup";
/// Said when no agent the deck supports is installed on this computer.
pub const NO_AGENT_INSTALLED: &str = "No supported agent is installed on this computer. Install one (dot-agent-deck docs installation), choose Other to type the command that starts yours, or set it up by hand.";
/// What a field shows in place of a value that looks like a credential.
pub const NOT_SHOWN_CREDENTIAL: &str = crate::deck_list::HIDDEN_CREDENTIAL;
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
/// The lead of the screen before **Prepare and show the command** writes
/// anything.
pub const SHOW_COMMAND_LEAD: &str = "Before it shows the command, this writes:";
/// What it writes in the cluster; `{context}` and `{namespace}` are filled in.
pub const WRITES_NAMESPACE: &str = "In the cluster of context {context}: the namespace {namespace}, created if it is missing, and labelled ate.dev/api-access=true if it is not, so the deck can reach Substrate's control API.";
/// The link's keys it writes in that namespace.
pub const WRITES_SECRETS: &str = "In namespace {namespace}: the deck's two link Secrets, which hold its keys, created when neither exists yet.";
/// The file it writes on this computer.
pub const WRITES_VALUES: &str = "On this computer: the values file {path}, which names the deck, its size and its credentials' Secrets.";
/// Under what it writes.
pub const SHOW_COMMAND_TAIL: &str = "The deck is not installed yet: you run the command it shows, or commit the values file where your GitOps tool reads it.";
/// The button that writes them and shows the command.
pub const CONFIRM_WRITE: &str = "Write them and show the command";
/// The lead of the screen **Prepare and show the command** ends on.
pub const SHOWN_LEAD: &str = "The namespace, the deck's keys and its values file are ready. Install the deck with this command, or commit the values file where your GitOps tool reads it:";
/// The values file's line on the screen **Prepare and show the command** ends on.
pub const SHOWN_VALUES_FILE: &str = "Values file: {path}";
/// Before the `remote add` command on the screen **Prepare and show the command** ends on.
pub const SHOWN_ADD: &str = "Once it runs, add it on this computer:";
/// Before the owner's command on the screen **Prepare and show the command** ends on.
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
    /// The refusal of a command that starts no agent the deck knows.
    pub setup_agent_unplaced: String,
    pub not_shown_credential: &'static str,
    pub advanced: &'static str,
    pub already_here: &'static str,
    pub not_a_deck: &'static str,
    pub found_searching: &'static str,
    pub found_choose: &'static str,
    pub found_none: &'static str,
    pub show_command_lead: &'static str,
    pub show_command_tail: &'static str,
    pub confirm_write: &'static str,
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
    /// What a client does to a deck in a cluster ([`super::manage`]).
    pub remove_deck: &'static str,
    pub upgrade: &'static str,
    pub upgrade_all: &'static str,
    pub change_credentials: &'static str,
    pub credentials_lead: &'static str,
    pub apply: &'static str,
    pub upgrade_warning: &'static str,
    pub change_warning: &'static str,
    pub not_deleted: &'static str,
    pub warning_too_small: &'static str,
    pub running: &'static str,
    /// A deck being removed: its state, and what it means.
    pub being_removed_state: &'static str,
    pub being_removed: &'static str,
    /// What a change asked for from an agent's pane is refused with.
    pub refused_from_agent: &'static str,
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
        setup_agent_unplaced: crate::blanket_approval::refusal(crate::blanket_approval::UNPLACED),
        not_shown_credential: NOT_SHOWN_CREDENTIAL,
        advanced: ADVANCED,
        already_here: ALREADY_HERE,
        not_a_deck: NOT_A_DECK,
        found_searching: FOUND_SEARCHING,
        found_choose: FOUND_CHOOSE,
        found_none: FOUND_NONE,
        show_command_lead: SHOW_COMMAND_LEAD,
        show_command_tail: SHOW_COMMAND_TAIL,
        confirm_write: CONFIRM_WRITE,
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
        remove_deck: super::manage::REMOVE_DECK,
        upgrade: super::manage::UPGRADE,
        upgrade_all: super::manage::UPGRADE_ALL,
        change_credentials: super::manage::CHANGE_CREDENTIALS,
        credentials_lead: super::manage::CREDENTIALS_LEAD,
        apply: super::manage::APPLY,
        upgrade_warning: super::manage::UPGRADE_WARNING,
        change_warning: super::manage::CHANGE_WARNING,
        not_deleted: super::manage::NOT_DELETED,
        warning_too_small: super::manage::TOO_SMALL,
        running: super::manage::RUNNING,
        being_removed_state: crate::substrate::removal::BEING_REMOVED_STATE,
        being_removed: crate::substrate::removal::BEING_REMOVED,
        refused_from_agent: crate::daemon_protocol::CLIENT_ONLY_REFUSED_FROM_AGENT,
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
        buttons: InstallButton::ALL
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

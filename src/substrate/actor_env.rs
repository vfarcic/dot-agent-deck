//! PRD #2662 M5a (audit A18-1): the environment an agent in Substrate is
//! started with.
//!
//! It is an allow-list: a variable is sent to the sandbox because the deck
//! put it there or because the role's approved configuration names it
//! (`env_passthrough`), and not otherwise ([`for_actor`]). A pane's
//! environment can hold anything this machine's does, and no list of what a
//! credential looks like is complete, so what the deck does not know stays
//! here. The deck's own variables are named one by one, with the value the
//! deck gives them where it is fixed, since a role that moves to Substrate
//! replays an environment this machine wrote.
//!
//! What a role names is checked again. A name that makes a program run other
//! code, such as a loader's or a shell's, is refused when the configuration is
//! read ([`validate_name`]), and so is one that looks like a credential's; a
//! value that looks like one is when the agent is started ([`refusal`]). A value in neither form is
//! sent: naming a variable is the person's decision to copy it.

use super::credentials::{self, PLACEHOLDER_VARS};

/// The environment variables the agent's TLS clients read a CA bundle from:
/// in a sandbox, the gateway's ([`TRUST_BUNDLE_FILE`]).
pub const TRUST_ENV: &[&str] = &["NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE", "GIT_SSL_CAINFO"];

/// Where the gateway's CA bundle is in an actor.
pub const TRUST_BUNDLE_FILE: &str = "/run/ate/egress-trust-bundle/trust-bundle.pem";

/// The deck's own control variables an agent in a sandbox needs: who it is,
/// and the work and telemetry run its reports belong to. Not its endpoints,
/// which its host sets, nor any other `DOT_AGENT_DECK_*`.
const CONTROL: &[&str] = &[
    crate::agent_pty::DOT_AGENT_DECK_PANE_ID,
    crate::agent_pty::DOT_AGENT_DECK_AGENT_ID,
    crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY,
    crate::work_journal::ENV_WORK_ID,
    crate::telemetry::shim::RUN_ID_ENV,
];

/// The settings of agent CLIs the deck starts them with, with their values:
/// each registered agent's status switch, and Claude Code's prompt
/// suggestions turned off.
fn launch_settings() -> impl Iterator<Item = (&'static str, &'static str)> {
    crate::agent_registry::ALL
        .iter()
        .filter_map(|spec| spec.status_osc7501)
        .map(|osc| osc.enable_env)
        .chain([(
            crate::unattended_pane::CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION,
            "false",
        )])
}

/// Whether `name=value` is one the deck itself put in a sandbox's
/// environment. git's entries are apart ([`credentials::deck_git_config`]).
fn decks_own(name: &str, value: &str) -> bool {
    CONTROL.contains(&name)
        || (TRUST_ENV.contains(&name) && value == TRUST_BUNDLE_FILE)
        || (PLACEHOLDER_VARS.contains(&name) && credentials::is_placeholder(value))
        || launch_settings().any(|own| own == (name, value))
}

/// The value `name` would have in a pane with the environment `env` on this
/// machine: the pane's own, else the daemon's (`inherited`).
fn value_of(
    name: &str,
    env: &[(String, String)],
    inherited: &impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let own = env.iter().rev().find(|(k, _)| k == name);
    own.map(|(_, v)| v.clone()).or_else(|| inherited(name))
}

/// What of `env`, a pane's environment, its agent is started with in a
/// sandbox: the deck's own variables, and those its role names
/// (`passthrough`), from `env` or else `inherited`. One of those that is not
/// set is left out, and so is one whose value looks like a credential, which
/// the start refuses before this ([`refusal`]).
pub fn for_actor(
    env: &[(String, String)],
    passthrough: &[String],
    inherited: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut sent: Vec<(String, String)> = env
        .iter()
        .filter(|(name, value)| decks_own(name, value))
        .cloned()
        .collect();
    sent.extend(credentials::deck_git_config(env));
    for name in passthrough {
        if validate_name(name).is_err() {
            continue;
        }
        if let Some(value) = value_of(name, env, &inherited)
            && !credentials::credential_text(&value)
        {
            sent.push((name.clone(), value));
        }
    }
    sent
}

/// This process's own environment, as [`for_actor`]'s `inherited`.
pub fn daemons(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Why a start that sends a role's `passthrough` is refused: one of them
/// holds what looks like a credential. The value is not in the answer.
pub fn refusal(
    passthrough: &[String],
    env: &[(String, String)],
    inherited: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let looks = |name: &&String| {
        value_of(name, env, &inherited).is_some_and(|v| credentials::credential_text(&v))
    };
    let name = passthrough.iter().find(looks)?;
    Some(format!(
        "its env_passthrough names {name}, whose value looks like a credential, and a value sent \
         to the sandbox is kept in every copy of it. {USE_A_SECRET}"
    ))
}

const USE_A_SECRET: &str = "Keep a model provider's key or a git token in a Kubernetes Secret and \
     name that in the Substrate settings";

/// Families of names that make a program run other code, refused in
/// `env_passthrough` whatever their value ([`runs_code`]): the dynamic
/// loader's, exported shell functions, and Lua's, which carry a version.
const CODE_PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "BASH_FUNC_",
    "LUA_INIT",
    "LUA_PATH",
    "LUA_CPATH",
];

/// Single names that do the same: each names code, a file of code or a
/// directory to load it from, for the program in the comment.
const CODE_NAMES: &[&str] = &[
    // The C library and OpenSSL.
    "GCONV_PATH",
    "GLIBC_TUNABLES",
    "OPENSSL_CONF",
    "OPENSSL_ENGINES",
    "OPENSSL_MODULES",
    // Shells: startup files, prompts (which run commands), options, and how
    // a command line is split and its programs found.
    "BASHOPTS",
    "BASH_ENV",
    "BASH_LOADABLES_PATH",
    "CDPATH",
    "ENV",
    "FPATH",
    "IFS",
    "PROMPT_COMMAND",
    "PS0",
    "PS1",
    "PS2",
    "PS4",
    "SHELLOPTS",
    "ZDOTDIR",
    // Python.
    "PYTHONBREAKPOINT",
    "PYTHONHOME",
    "PYTHONINSPECT",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONUSERBASE",
    "PYTHONWARNINGS",
    // Node.js and Bun.
    "BUN_INSPECT_PRELOAD",
    "BUN_OPTIONS",
    "NODE_OPTIONS",
    "NODE_PATH",
    "NODE_REPL_EXTERNAL_MODULE",
    // Perl, Ruby and PHP.
    "PERL5DB",
    "PERL5LIB",
    "PERL5OPT",
    "PERLLIB",
    "PHPRC",
    "PHP_INI_SCAN_DIR",
    "RUBYLIB",
    "RUBYOPT",
    // Java.
    "CLASSPATH",
    "JAVA_TOOL_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "_JAVA_OPTIONS",
    // Helpers that ssh and less start.
    "LESSCLOSE",
    "LESSOPEN",
    "SSH_ASKPASS",
];

/// Whether `name` makes a program run code its value names. git's are
/// refused as a family, since most name a program, a repository or a
/// configuration (and so its hooks), except who a commit is by.
///
/// The list is of what the loader, the shells, the common interpreters and
/// git read by themselves. It is not every variable some program runs: build
/// tools have their own, and `EDITOR`, `VISUAL` and `PAGER` pass, since
/// running the program they name is what a role that names them asks for.
/// What keeps any of them away from the agent host's own rights is that only
/// the agent is given them (`agent_host::agent`'s launch).
fn runs_code(name: &str) -> bool {
    const COMMIT_IDENTITY: &[&str] = &["GIT_AUTHOR_", "GIT_COMMITTER_"];
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| name.starts_with(prefix));
    CODE_NAMES.contains(&name)
        || starts(CODE_PREFIXES)
        || (name.starts_with("GIT_") && !starts(COMMIT_IDENTITY))
}

/// One `env_passthrough` entry, checked: a variable's name, not one the deck
/// or the agent's host sets, not one that makes a program run other code
/// ([`runs_code`]), and not one that reads as a credential's.
pub fn validate_name(name: &str) -> Result<String, String> {
    const HOSTS: &[&str] = &["HOME", "PATH", "SHELL", "TERM"];
    let name = name.trim();
    let mut chars = name.chars();
    let is_name = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_name {
        return Err(format!(
            "{name:?}, which is not the name of an environment variable: give the name alone, \
             such as RUST_LOG, without a value"
        ));
    }
    let managed = PLACEHOLDER_VARS.contains(&name)
        || TRUST_ENV.contains(&name)
        || HOSTS.contains(&name)
        || name.starts_with("DOT_AGENT_DECK_")
        || name.starts_with("GIT_CONFIG_")
        || launch_settings().any(|(own, _)| own == name);
    if managed {
        return Err(format!(
            "{name:?}, which DOT Deck sets itself for an agent in Substrate"
        ));
    }
    if runs_code(name) {
        return Err(format!(
            "{name:?}, which can make the programs in the sandbox run other code, so it is not \
             passed whatever its value: if the agent needs it, write it into the role's command, \
             as in `{name}=… claude`"
        ));
    }
    if credentials::credential_name(name) {
        return Err(format!(
            "{name:?}, which is named like a credential, and a value sent to the sandbox is kept \
             in every copy of it. {USE_A_SECRET}"
        ));
    }
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// Scenario: a role names `RUST_LOG`, `TEAM_REGION` and `NOT_SET` in `env_passthrough` (audit A18-1). Its agent in Substrate is started with the pane's own `RUST_LOG`, and with `TEAM_REGION` as the deck's environment has it; `NOT_SET`, which neither has, and `OTHER`, which the role does not name, are left out. A named variable whose value is a token refuses the start, naming the variable and not its value, and is not sent either.
    #[spec("substrate/creds/005")]
    #[test]
    fn creds_005_a_variable_the_role_names_reaches_the_sandbox() {
        let pane = env(&[
            ("DOT_AGENT_DECK_PANE_ID", "p"),
            ("RUST_LOG", "debug"),
            ("OTHER", "stays here"),
        ]);
        let deck = |name: &str| match name {
            "RUST_LOG" => Some("info".to_string()),
            "TEAM_REGION" => Some("eu".to_string()),
            "OTHER" => Some("stays here too".to_string()),
            "DEPLOY_WITH" => Some("ghp_made-up".to_string()),
            _ => None,
        };
        let named = names(&["RUST_LOG", "TEAM_REGION", "NOT_SET"]);
        assert_eq!(refusal(&named, &pane, deck), None);
        assert_eq!(
            for_actor(&pane, &named, deck),
            env(&[
                ("DOT_AGENT_DECK_PANE_ID", "p"),
                ("RUST_LOG", "debug"),
                ("TEAM_REGION", "eu"),
            ])
        );

        let named = names(&["DEPLOY_WITH"]);
        let why = refusal(&named, &pane, deck).expect("a token is not sent");
        assert!(why.contains("DEPLOY_WITH"), "{why}");
        assert!(!why.contains("ghp_"), "{why}");
        // PRD #2662 MD1: a Claude subscription token's shape is refused too.
        let oauth = |name: &str| (name == "TEAM_LOGIN").then(|| "sk-ant-oat01-made-up".to_string());
        let named = names(&["TEAM_LOGIN"]);
        assert!(refusal(&named, &[], oauth).is_some());
        assert_eq!(for_actor(&[], &named, oauth), env(&[]));
        // A person's own token in the pane is not sent; the deck's placeholder is.
        let own = env(&[("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat01-mine")]);
        assert_eq!(for_actor(&own, &[], |_| None), env(&[]));
        let placeholder = credentials::placeholder(credentials::Credential::ClaudeToken);
        let ours = env(&[("CLAUDE_CODE_OAUTH_TOKEN", &placeholder)]);
        assert_eq!(for_actor(&ours, &[], |_| None), ours);
        assert_eq!(
            for_actor(&pane, &named, deck),
            env(&[("DOT_AGENT_DECK_PANE_ID", "p")])
        );
    }

    /// Scenario: `env_passthrough` entries are checked one by one. Ordinary names pass; a name with a value, a space or nothing in it is refused, and so is one the deck sets itself (a placeholder's, the certificate bundle's, git's, any `DOT_AGENT_DECK_*`, `HOME` and `PATH`) and one named like a credential, each with the entry and why.
    #[spec("substrate/creds/006")]
    #[test]
    fn creds_006_a_passthrough_names_neither_the_decks_variables_nor_a_credential() {
        for name in ["RUST_LOG", "_x", "CLAUDE_CODE_MAX_OUTPUT_TOKENS", "EDITOR"] {
            assert_eq!(validate_name(name).as_deref(), Ok(name));
        }
        let refused = |name: &str, why: &str| {
            let said = validate_name(name).expect_err(name);
            assert!(
                said.contains(&format!("{name:?}")) && said.contains(why),
                "{said}"
            );
        };
        for name in ["", "A=b", "A B", "1A", "A-B", "*"] {
            refused(name, "not the name");
        }
        for name in PLACEHOLDER_VARS.iter().chain(TRUST_ENV).chain(&[
            "HOME",
            "PATH",
            "DOT_AGENT_DECK_SOCKET",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
            "AGY_CLI_OSC7501",
        ]) {
            refused(name, "sets itself");
        }
        // PRD #2662 MD1: the subscription token's variable is the deck's.
        assert!(PLACEHOLDER_VARS.contains(&"CLAUDE_CODE_OAUTH_TOKEN"));
        refused("CLAUDE_CODE_OAUTH_TOKEN", "sets itself");
        for name in [
            "AWS_SECRET_ACCESS_KEY",
            "GITHUB_TOKEN",
            "PGPASSWORD",
            "AZURE_STORAGE_CONNECTION_STRING",
            "OTEL_EXPORTER_OTLP_HEADERS",
        ] {
            refused(name, "named like a credential");
        }
    }

    /// Scenario: `env_passthrough` names a variable that makes a program run other code: a loader's, a shell's, an interpreter's, a git setting that names a program or a repository, or one that names a helper (Qodo 4897902688). Each is refused whatever its value, naming the entry and why, and is not sent even when a list that holds it reaches the start. A variable of the same family that only carries a value passes.
    #[spec("substrate/creds/006")]
    #[test]
    fn creds_006_a_name_that_makes_a_program_run_code_is_refused() {
        for name in [
            "LD_PRELOAD",
            "LD_AUDIT",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "GCONV_PATH",
            "GLIBC_TUNABLES",
            "OPENSSL_CONF",
            "BASH_ENV",
            "ENV",
            "ZDOTDIR",
            "PROMPT_COMMAND",
            "PS4",
            "IFS",
            "SHELLOPTS",
            "PYTHONSTARTUP",
            "PYTHONPATH",
            "NODE_OPTIONS",
            "NODE_PATH",
            "PERL5OPT",
            "PERL5LIB",
            "RUBYOPT",
            "LUA_INIT_5_4",
            "JAVA_TOOL_OPTIONS",
            "GIT_SSH_COMMAND",
            "GIT_EXTERNAL_DIFF",
            "GIT_EXEC_PATH",
            "GIT_TEMPLATE_DIR",
            "GIT_DIR",
            "LESSOPEN",
        ] {
            let said = validate_name(name).expect_err(name);
            assert!(
                said.contains(&format!("{name:?}")) && said.contains("run other code"),
                "{said}"
            );
            // Where the message sends the reader, which still reads as Claude
            // Code's command.
            assert!(said.contains("the role's command"), "{said}");
            assert_eq!(
                crate::event::AgentType::from_command(Some(&format!("{name}=x claude"))),
                Some(crate::event::AgentType::ClaudeCode),
                "{name}"
            );
            assert_eq!(
                for_actor(&env(&[(name, "x")]), &names(&[name]), |_| None),
                env(&[]),
                "{name}"
            );
        }
        for name in [
            "GIT_AUTHOR_NAME",
            "GIT_COMMITTER_EMAIL",
            "PYTHONUNBUFFERED",
            "NODE_ENV",
            "LDFLAGS",
            "ENVIRONMENT",
        ] {
            assert_eq!(validate_name(name).as_deref(), Ok(name));
        }
    }
}

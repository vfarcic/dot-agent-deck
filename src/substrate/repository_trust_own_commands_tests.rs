//! How the deck follows the commands of this repository's own project file.

use std::collections::BTreeSet;
use std::path::Path;

use spec::spec;

use super::counted;

/// Scenario: Take the role commands of this repository's own project file. The deck follows each, so its teams ask again only when something of theirs changes, the launcher's files among it.
#[spec("substrate/trust/003")]
#[test]
fn trust_003_this_repositorys_own_commands_are_followed() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(".dot-agent-deck.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let config = crate::project_config::parse_project_config(&text, &file).unwrap();
    let roles = config.orchestrations.iter().flat_map(|team| &team.roles);
    let commands: BTreeSet<&str> = roles.map(|role| role.command.as_str()).collect();
    assert!(!commands.is_empty());
    let word = "a-script";
    let mut launcher = counted(&format!("devbox run {word}"), "").unwrap();
    launcher.retain(|path| !path.contains(word));
    assert!(!launcher.is_empty());
    for command in commands {
        let files = counted(command, "").unwrap_or_else(|| panic!("{command}"));
        let missing: Vec<_> = launcher.difference(&files).collect();
        assert!(missing.is_empty(), "{command}: {missing:?}");
    }
}

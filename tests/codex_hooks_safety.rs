#![cfg(unix)]

//! Fast safety coverage for Codex hook installation and wrapper trust scoping.

// Issue #322. Fast-tier, does NOT link `tests/common/lib.rs`; the ~40-line
// crate-internal resolver is `#[path]`-included instead, at two extra test
// executions rather than the harness's ~530. The 14 scratch dirs here are
// pinned Codex homes and wrapper fixtures — small, but they were landing in the
// OS temp dir, which on this project's dev box is the RAM-backed `/tmp` the
// issue is about. See `docs/develop/e2e-temp-dirs.md`.
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::process::{Command, Output, Stdio};

use dot_agent_deck::codex_hooks_manage::{
    CodexHookEntry, DeckCommandMatch, deck_owned_entries, expected_hook_command, install_to,
};
use serde_json::{Value, json};
use spec::spec;

const DECK_BINARY: &str = "/opt/dot-agent-deck/bin/dot-agent-deck";
const TRUST_BYPASS_FLAG: &str = "--dangerously-bypass-hook-trust";
/// The signature every deck-authored Codex hook command ends with. Spelled here
/// so a test can recognise a deck command without reproducing the writer.
const DECK_COMMAND_SUFFIX: &str = "hook --agent codex";

fn hooks_path(home: &std::path::Path) -> std::path::PathBuf {
    home.join("hooks.json")
}

fn write_hooks(home: &std::path::Path, value: &Value) {
    std::fs::write(
        hooks_path(home),
        serde_json::to_vec_pretty(value).expect("serialize hooks fixture"),
    )
    .expect("write hooks fixture");
}

fn read_hooks(home: &std::path::Path) -> Value {
    serde_json::from_slice(&std::fs::read(hooks_path(home)).expect("read hooks fixture"))
        .expect("parse hooks fixture")
}

fn assert_incompatible_config_is_untouched(value: Value) {
    let home = test_temp::tempdir().expect("create Codex home");
    write_hooks(home.path(), &value);
    let original = std::fs::read(hooks_path(home.path())).expect("read original hooks");

    let result = install_to(home.path(), DECK_BINARY);

    assert!(
        result.is_err(),
        "structurally incompatible hooks.json must return an error instead of being replaced"
    );
    assert_eq!(
        std::fs::read(hooks_path(home.path())).expect("read hooks after rejected install"),
        original,
        "structurally incompatible hooks.json must remain byte-for-byte unchanged"
    );
}

fn write_fake_codex(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("codex");
    std::fs::write(
        &path,
        "#!/bin/sh\nif [ \"${1:-}\" = app-server ]; then\n    IFS= read -r _initialize\n    printf '%s\\n' '{\"id\":1,\"result\":{\"userAgent\":\"trust-test\",\"codexHome\":\"test\",\"platformFamily\":\"unix\",\"platformOs\":\"linux\"}}'\n    IFS= read -r _list\n    printf '%s\\n' \"$CODEX_HOOK_LIST_RESPONSE\" | sed \"s|__CODEX_HOME__|$CODEX_HOME|g\"\n    exit 0\nfi\nprintf '%s\\n' \"$@\" > \"$CODEX_ARGS_RECORD\"\nprintf '%s\\n' \"$CODEX_HOME\" > \"$CODEX_HOME_RECORD\"\n",
    )
    .expect("write fake codex");
    let mut permissions = std::fs::metadata(&path)
        .expect("stat fake codex")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("make fake codex executable");
    path
}

/// Seed a durable deck at `<home>/.local/bin/dot-agent-deck` and return its path.
///
/// PRD #381's resolver refuses to pin the `target/{debug,release}` binary it is
/// running from into another program's persistent config, so a test that drives
/// the real `hooks install` CLI has to hand it a durable candidate of its own.
/// Seeding one inside the fixture — instead of letting the resolver walk out to
/// whatever the developer has at `~/.local/bin/dot-agent-deck` — is what makes
/// the outcome the fixture's rather than the host's. That leak is why PR #733
/// passed locally and failed on all three CI runners at once.
///
/// The candidate is never executed, only stat'd, so a two-line script is
/// enough; the exec bit and the owner-only write mode are the parts the
/// resolver actually reads.
fn seed_durable_binary(home: &std::path::Path) -> std::path::PathBuf {
    let bin_dir = home.join(".local").join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create durable bin dir");
    let durable = bin_dir.join(format!(
        "{}{}",
        dot_agent_deck::platform::paths::DEFAULT_BINARY_NAME,
        std::env::consts::EXE_SUFFIX
    ));
    std::fs::write(&durable, "#!/bin/sh\nexit 0\n").expect("write durable deck");
    let mut permissions = std::fs::metadata(&durable)
        .expect("stat durable deck")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&durable, permissions).expect("make durable deck executable");
    durable
}

/// Seed an executable regular file at `path`, creating its parents.
///
/// Stands for "a second, perfectly valid deck install": absolute, present,
/// executable and outside any `target/{debug,release}` directory, which is the
/// whole of what `platform::paths::pin_is_repairable` asks before deciding a pin
/// must be left alone. Never executed — only stat'd.
fn seed_executable(path: &std::path::Path) -> String {
    std::fs::create_dir_all(path.parent().expect("seeded binary has a parent"))
        .expect("create seeded binary dir");
    std::fs::write(path, "#!/bin/sh\nexit 0\n").expect("write seeded binary");
    let mut permissions = std::fs::metadata(path)
        .expect("stat seeded binary")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("make seeded binary executable");
    path.to_str()
        .expect("seeded binary path is UTF-8")
        .to_string()
}

/// Every deck-owned command under `event`, in file order.
fn deck_commands_for(home: &std::path::Path, event: &str) -> Vec<String> {
    read_hooks(home)["hooks"][event]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .flat_map(|rule| {
            rule["hooks"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
        })
        .filter_map(|handler| handler["command"].as_str().map(str::to_string))
        .filter(|command| command.ends_with(DECK_COMMAND_SUFFIX))
        .collect()
}

fn write_fake_program(path: &std::path::Path) {
    std::fs::copy(path.parent().expect("program parent").join("codex"), path)
        .expect("copy fake program");
    let mut permissions = std::fs::metadata(path)
        .expect("stat fake program")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("make fake program executable");
}

fn hook_entry(
    key: &str,
    command: &str,
    source_path: &str,
    current_hash: &str,
    is_managed: bool,
) -> Value {
    json!({
        "key": key,
        "eventName": "preToolUse",
        "handlerType": "command",
        "matcher": null,
        "command": command,
        "timeoutSec": 600,
        "statusMessage": null,
        "sourcePath": source_path,
        "source": "user",
        "pluginId": null,
        "displayOrder": 0,
        "enabled": true,
        "isManaged": is_managed,
        "currentHash": current_hash,
        "trustStatus": "untrusted"
    })
}

fn hook_list_response(entries: Vec<Value>) -> String {
    json!({
        "id": 2,
        "result": {
            "data": [{
                "cwd": "/workspace",
                "hooks": entries,
                "warnings": [],
                "errors": []
            }]
        }
    })
    .to_string()
}

/// Run the wrapper against a fake Codex, with the deck's own `$HOME` pinned at
/// `deck_home`.
///
/// **`deck_home` is load-bearing, not hygiene** (issue #730). Since the trust
/// predicate narrowed to the exact command the install just wrote, the value
/// `platform::paths::durable_binary_path` resolves decides which listed entry is
/// trust-eligible — and step 2a of that resolver hangs off `$HOME`. Inheriting
/// the developer's real one would let `~/.local/bin/dot-agent-deck` (present on
/// a dev box, absent on every CI runner) pick the outcome, which is the leak
/// `codex_hooks_004`'s comment already records costing PR #733 a full CI round.
/// Seed it with [`seed_durable_binary`] and spell the expected command from the
/// path it returns.
fn run_wrapped_program(
    program: &std::path::Path,
    codex_home: &std::path::Path,
    fixture_dir: &std::path::Path,
    deck_home: &std::path::Path,
    hook_response: &str,
) -> (Output, Vec<String>, String) {
    let args_record = fixture_dir.join("args.txt");
    let home_record = fixture_dir.join("home.txt");
    let path = format!(
        "{}:{}",
        fixture_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["wrap", "--agent", "codex", "--"])
        .arg(program)
        .env("PATH", path)
        .env("HOME", deck_home)
        .env("CODEX_HOME", codex_home)
        .env("CODEX_ARGS_RECORD", &args_record)
        .env("CODEX_HOME_RECORD", &home_record)
        .env("CODEX_HOOK_LIST_RESPONSE", hook_response)
        .env("DOT_AGENT_DECK_PANE_ID", "codex-trust-test-pane")
        // Pin the hook endpoint at a dead path inside the fixture. The wrapper
        // emits `SessionStart`/`Idle` as it runs and resolves this var at emit
        // time, so without it the events travel to whatever daemon the
        // developer's `XDG_RUNTIME_DIR` points at — landing in their live deck
        // as a card for a pane that does not exist. Nothing listens here, and
        // `hook::send_to_socket` treats an unreachable socket as a no-op.
        .env("DOT_AGENT_DECK_SOCKET", fixture_dir.join("nowhere.sock"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run wrapper with fake Codex program");
    let args = std::fs::read_to_string(args_record)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let observed_home = std::fs::read_to_string(home_record)
        .unwrap_or_default()
        .trim()
        .to_string();
    (output, args, observed_home)
}

fn trust_state_keys(home: &std::path::Path) -> Vec<String> {
    let path = home.join("config.toml");
    let contents = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "scoped trust config was not written at {}: {e}",
            path.display()
        )
    });
    let root: toml::Value = toml::from_str(&contents).expect("parse Codex config.toml");
    let mut keys = root
        .get("hooks")
        .and_then(|value| value.get("state"))
        .and_then(toml::Value::as_table)
        .expect("config.toml has [hooks.state] entries")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    keys
}

fn run_fake_codex(
    agent: &str,
    codex_home: &std::path::Path,
    fixture_dir: &std::path::Path,
) -> (Output, Vec<String>) {
    let fake_codex = write_fake_codex(fixture_dir);
    let args_record = fixture_dir.join("args.txt");
    let output = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["wrap", "--agent", agent, "--"])
        .arg(fake_codex)
        .env("CODEX_HOME", codex_home)
        .env("CODEX_ARGS_RECORD", &args_record)
        .env("CODEX_HOME_RECORD", fixture_dir.join("home.txt"))
        .env("CODEX_HOOK_LIST_RESPONSE", hook_list_response(Vec::new()))
        // Same reason as `run_wrapped_program` above: the wrapper emits as it
        // runs and resolves its endpoint at emit time. This site inherits no
        // pane id of its own, so without the pin it tags events with the pane
        // of whatever deck is running the suite and writes status into that
        // real card.
        .env("DOT_AGENT_DECK_SOCKET", fixture_dir.join("nowhere.sock"))
        .env_remove("DOT_AGENT_DECK_PANE_ID")
        .env_remove("DOT_AGENT_DECK_AGENT_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run wrapper with fake codex");
    let args = std::fs::read_to_string(args_record)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    (output, args)
}

/// Scenario: Install deck hooks into a Codex home containing an unrelated user hook whose command mentions dot-agent-deck as an audit argument. The user rule must remain present while exactly one deck-owned rule is installed.
#[test]
fn codex_hooks_install_001_substring_match_does_not_delete_user_hook() {
    let home = test_temp::tempdir().expect("create Codex home");
    let user_command = "/usr/local/bin/audit-wrapper --watch dot-agent-deck";
    write_hooks(
        home.path(),
        &json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [{"type": "command", "command": user_command}]
                }]
            }
        }),
    );

    install_to(home.path(), DECK_BINARY).expect("install deck hooks");

    let rules = read_hooks(home.path())["hooks"]["PreToolUse"]
        .as_array()
        .expect("PreToolUse rules")
        .clone();
    assert!(
        rules
            .iter()
            .any(|rule| rule["hooks"][0]["command"] == user_command),
        "a user hook that merely mentions dot-agent-deck must be preserved; rules={rules:?}"
    );
}

/// Scenario: Attempt installation over malformed hooks.json. Installation must either reject the file without changing it or preserve the original bytes in a backup before writing replacement content.
#[test]
fn codex_hooks_install_002_malformed_json_is_never_discarded() {
    let home = test_temp::tempdir().expect("create Codex home");
    let original = b"{\n  \"hooks\": [this is user data\n";
    std::fs::write(hooks_path(home.path()), original).expect("write malformed hooks fixture");

    let result = install_to(home.path(), DECK_BINARY);
    let current = std::fs::read(hooks_path(home.path())).expect("read hooks after install");
    let backup_preserved = std::fs::read_dir(home.path())
        .expect("list Codex home")
        .filter_map(Result::ok)
        .filter(|entry| entry.path() != hooks_path(home.path()))
        .any(|entry| std::fs::read(entry.path()).is_ok_and(|bytes| bytes == original));

    let safely_rejected = result.is_err() && current == original;
    assert!(
        safely_rejected || backup_preserved,
        "malformed hooks.json was discarded: result={result:?} current={:?}",
        String::from_utf8_lossy(&current)
    );
}

/// Scenario: Attempt installation when hooks.json has a non-object root. Installation must fail and leave the incompatible user file unchanged.
#[test]
fn codex_hooks_install_003_non_object_root_is_untouched() {
    assert_incompatible_config_is_untouched(json!(["user-hook-config"]));
}

/// Scenario: Attempt installation when the hooks field is not an object. Installation must fail and leave the incompatible user file unchanged.
#[test]
fn codex_hooks_install_004_non_object_hooks_field_is_untouched() {
    assert_incompatible_config_is_untouched(json!({"hooks": ["user-hook-config"]}));
}

/// Scenario: Attempt installation when an existing event value is not an array. Installation must fail and leave the incompatible user file unchanged.
#[test]
fn codex_hooks_install_005_non_array_event_is_untouched() {
    assert_incompatible_config_is_untouched(json!({
        "hooks": {"PreToolUse": {"user": "hook-config"}}
    }));
}

/// Scenario: Reinstall deck hooks over an existing valid file. The installer must publish through a same-directory replacement rather than truncating the destination inode in place.
#[test]
fn codex_hooks_install_006_write_is_atomic_replacement() {
    let home = test_temp::tempdir().expect("create Codex home");
    write_hooks(
        home.path(),
        &json!({
            "hooks": {
                "PreToolUse": [{
                    "hooks": [{"type": "command", "command": "/user/own-hook"}]
                }]
            }
        }),
    );
    let before_inode = std::fs::metadata(hooks_path(home.path()))
        .expect("stat hooks before install")
        .ino();

    install_to(home.path(), DECK_BINARY).expect("install deck hooks");

    let after_inode = std::fs::metadata(hooks_path(home.path()))
        .expect("stat hooks after install")
        .ino();
    assert_ne!(
        after_inode, before_inode,
        "hooks.json must be atomically replaced via temp file and rename, not truncated in place"
    );
}

/// Scenario: Seed a Codex hooks.json whose single PreToolUse rule object carries both a deck command and the user's own audit handler under one matcher, then reinstall from that same deck path. The user's handler and the rule's matcher must survive, and the deck's command must be refreshed where it already sat so the user's handler keeps the index Codex keys its trust record to.
#[test]
fn codex_hooks_install_007_a_mixed_rule_keeps_the_users_sibling_handler() {
    let home = test_temp::tempdir().expect("create Codex home");
    let user_command = "/usr/local/bin/my-critical-audit.sh";
    let deck_command = expected_hook_command(DECK_BINARY);
    write_hooks(
        home.path(),
        &json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [
                        { "type": "command", "command": deck_command },
                        { "type": "command", "command": user_command },
                    ]
                }]
            }
        }),
    );

    install_to(home.path(), DECK_BINARY).expect("install deck hooks");

    let rules = read_hooks(home.path())["hooks"]["PreToolUse"]
        .as_array()
        .expect("PreToolUse rules")
        .clone();
    let shared = rules
        .iter()
        .find(|rule| rule["matcher"] == json!("Bash"))
        .unwrap_or_else(|| {
            panic!("the rule object the user shared with the deck was deleted: {rules:?}")
        });
    // Issue #1034 INVERTED this assertion, and the inversion is the fix rather
    // than a relaxation. Until then the deck's command was taken out of the
    // shared rule and re-added as a rule of its own, which left the user's
    // handler alone but MOVED it from `…:0:1` to `…:0:0` — and Codex keys a
    // trust grant by exactly that index, so the user's trusted handler came
    // back untrusted. The deck's command is now refreshed where it already sat,
    // so the rule still carries both handlers in the order it always did.
    assert_eq!(
        shared["hooks"].as_array().map(Vec::len),
        Some(2),
        "the shared rule must still carry both handlers, refreshed in place: {shared:?}"
    );
    assert_eq!(
        shared["hooks"][0]["command"],
        json!(deck_command),
        "the deck's command must be refreshed at the index it already occupied: {shared:?}"
    );
    assert_eq!(
        shared["hooks"][1]["command"],
        json!(user_command),
        "the user's sibling handler must survive at the index its trust record is keyed to: \
         {shared:?}"
    );
    assert_eq!(
        rules.len(),
        1,
        "no second deck rule may be appended beside the refreshed one: {rules:?}"
    );
    assert_eq!(
        deck_commands_for(home.path(), "PreToolUse"),
        vec![deck_command],
        "the deck's own rule must be refreshed exactly once: {rules:?}"
    );
}

/// Scenario: Reinstall Codex hooks over a second valid deck installation, and separately over a missing installation. Both are replaced in place with exactly one command for the installing deck.
#[test]
fn codex_hooks_install_008_valid_and_dead_deck_pins_are_replaced_in_place() {
    let fixture = test_temp::tempdir().expect("create install fixture");
    let installing = seed_executable(&fixture.path().join("this-install").join("dot-agent-deck"));
    let installing_command = expected_hook_command(&installing);

    // Arm 1 — a different still-valid install with the deck's basename.
    // The valid sibling must be replaced under the consolidation policy.
    let other = seed_executable(&fixture.path().join("other-install").join("dot-agent-deck"));
    let other_command = expected_hook_command(&other);
    let valid = test_temp::tempdir().expect("create Codex home");
    write_hooks(
        valid.path(),
        &json!({
            "hooks": {
                "SessionStart": [
                    { "hooks": [ { "type": "command", "command": other_command } ] }
                ]
            }
        }),
    );

    install_to(valid.path(), &installing).expect("install over a valid foreign pin");

    assert_eq!(
        deck_commands_for(valid.path(), "SessionStart"),
        vec![installing_command.clone()],
        "a different valid deck install must be replaced in place, never appended alongside"
    );

    // Arm 2 — the same shape with a missing binary still exercises dead-pin repair.
    let dead = fixture
        .path()
        .join("pruned-worktree")
        .join("dot-agent-deck");
    assert!(!dead.exists(), "the dead path must genuinely not exist");
    let dead_command = expected_hook_command(dead.to_str().expect("dead path is UTF-8"));
    let gone = test_temp::tempdir().expect("create Codex home");
    write_hooks(
        gone.path(),
        &json!({
            "hooks": {
                "SessionStart": [
                    { "hooks": [ { "type": "command", "command": dead_command } ] }
                ]
            }
        }),
    );

    install_to(gone.path(), &installing).expect("install over a dead pin");

    assert_eq!(
        deck_commands_for(gone.path(), "SessionStart"),
        vec![installing_command],
        "a deck pin whose binary is positively missing must still be repaired away"
    );
}

/// Scenario: Build a Codex hooks/list reply carrying the exact command the deck installs beside a crafted look-alike that merely ends with the same `hook --agent codex` verb, both unmanaged and both sourced from the deck's own hooks.json. Only the exact command may be selected for a trust write, while the wider revocation predicate still claims both.
#[spec("codex/trust/004")]
#[test]
fn codex_trust_004_only_the_exact_generated_command_is_trust_eligible() {
    let home = test_temp::tempdir().expect("create Codex home");
    let source_path = home.path().join("hooks.json");
    let deck_command = expected_hook_command(DECK_BINARY);
    let entry = |key: &str, command: &str| CodexHookEntry {
        key: key.to_string(),
        command: command.to_string(),
        source_path: source_path.clone(),
        current_hash: format!("sha256:{key}"),
        trust_status: "untrusted".to_string(),
        is_managed: Some(false),
        enabled: None,
    };
    // The class, not an exploit: the deck's verb is a convention anything able
    // to write into `hooks.json` can also end a command with, so under the old
    // suffix test a command naming some OTHER executable was indistinguishable
    // from a deck entry — and a `trusted_hash` record is Codex's permission to
    // run it. Tightening the suffix cannot fix that; comparing against the exact
    // command the deck emits for the path it validated can.
    let entries = vec![
        entry("deck", &deck_command),
        entry("crafted", "/usr/local/bin/not-the-deck hook --agent codex"),
        entry("mention", "/usr/local/bin/audit --watch dot-agent-deck"),
    ];

    let trustable: Vec<&str> = deck_owned_entries(
        &entries,
        home.path(),
        DeckCommandMatch::Exact(&deck_command),
    )
    .into_iter()
    .map(|entry| entry.key.as_str())
    .collect();
    assert_eq!(
        trustable,
        vec!["deck"],
        "only the exact installed deck command may be handed a trusted_hash"
    );

    // The revocation predicate is deliberately the wider one: an uninstall
    // deletes every deck-owned command from `hooks.json` whichever install wrote
    // it, so narrowing here would orphan that entry's trust record.
    let revocable: Vec<&str> =
        deck_owned_entries(&entries, home.path(), DeckCommandMatch::Signature)
            .into_iter()
            .map(|entry| entry.key.as_str())
            .collect();
    assert_eq!(
        revocable,
        vec!["deck", "crafted"],
        "untrust must still reach any deck-signature command in the deck's own hooks.json"
    );
}

/// Issue #730 / auditor item 2: an entry whose listing carried NO `isManaged`
/// field is resolved per DIRECTION, not by one shared default.
///
/// Condition 3 of the trust predicate is fail-**closed** for the grant and
/// fail-**open** for the revocation, so the absent field cannot have a single
/// answer: `Exact` must drop the entry (never hand a `trusted_hash` to something
/// that might be root-provisioned) while `Signature` must keep it (an untrust
/// that narrows here leaves records behind after `hooks uninstall` deleted the
/// definitions, which `untrust_deck_hooks_in`'s own doc forbids). The old
/// `.unwrap_or(false)` decoder got the grant wrong; a blanket `.unwrap_or(true)`
/// would have got the revocation wrong.
///
/// Scope of the claim being defended: `isManaged` was present on every entry of
/// every listing **codex-cli 0.149.0** produced, across four entry shapes, so
/// `None` is protocol drift rather than an expected state today. That is a
/// measurement about 0.149.0, not about Codex in general — which is precisely
/// why the drift case gets a deliberate answer instead of a default.
#[test]
fn codex_trust_an_absent_is_managed_field_resolves_per_direction() {
    let home = test_temp::tempdir().expect("create Codex home");
    let source_path = home.path().join("hooks.json");
    let deck_command = expected_hook_command(DECK_BINARY);
    let entry = |key: &str, is_managed: Option<bool>| CodexHookEntry {
        key: key.to_string(),
        command: deck_command.clone(),
        source_path: source_path.clone(),
        current_hash: format!("sha256:{key}"),
        trust_status: "untrusted".to_string(),
        is_managed,
        enabled: None,
    };
    let entries = vec![
        entry("present-false", Some(false)),
        entry("absent", None),
        entry("present-true", Some(true)),
    ];

    let selected = |how: DeckCommandMatch<'_>| -> Vec<&str> {
        deck_owned_entries(&entries, home.path(), how)
            .into_iter()
            .map(|entry| entry.key.as_str())
            .collect()
    };

    assert_eq!(
        selected(DeckCommandMatch::Exact(&deck_command)),
        vec!["present-false"],
        "a grant must refuse an entry whose isManaged the listing did not carry"
    );
    assert_eq!(
        selected(DeckCommandMatch::Signature),
        vec!["present-false", "absent"],
        "a revocation must still reach an entry whose isManaged the listing did not carry"
    );
}

/// Scenario: Wrap a direct executable named codex while explicitly declaring the agent as Claude. The wrapper must neither install Codex hooks nor inject Codex's hook-trust bypass flag.
#[test]
fn codex_hooks_trust_001_direct_codex_requires_codex_identity() {
    let fixture = test_temp::tempdir().expect("create wrapper fixture");
    let home = test_temp::tempdir().expect("create Codex home");

    let (output, args) = run_fake_codex("claude", home.path(), fixture.path());

    assert!(output.status.success(), "wrapper failed: {output:?}");
    assert!(
        !hooks_path(home.path()).exists(),
        "non-Codex identity must not install Codex hooks"
    );
    assert!(
        !args.iter().any(|arg| arg == TRUST_BYPASS_FLAG),
        "non-Codex identity trusted hooks globally: args={args:?}"
    );
}

/// Scenario: Launch a bare Codex stand-in and a launcher with a mixed hooks/list response from the pinned home. Only the unmanaged entry whose command is exactly the one the deck just installed may receive a scoped trust record; foreign, differently sourced, managed, merely name-mentioning, and crafted same-suffix commands must all remain untrusted.
#[spec("codex/trust/002")]
#[test]
fn codex_trust_002_only_pinned_unmanaged_deck_entries_are_trusted() {
    for launcher in [false, true] {
        let fixture = test_temp::tempdir().expect("create wrapper fixture");
        let home = test_temp::tempdir().expect("create Codex home");
        let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
        let deck_command = expected_hook_command(
            seed_durable_binary(deck_home.path())
                .to_str()
                .expect("durable path is UTF-8"),
        );
        let fake_codex = write_fake_codex(fixture.path());
        write_hooks(
            home.path(),
            &json!({
                "hooks": {
                    "PreToolUse": [{
                        "hooks": [{
                            "type": "command",
                            "command": "/usr/local/bin/foreign-hook"
                        }]
                    }]
                }
            }),
        );
        let program = if launcher {
            let path = fixture.path().join("launcher.sh");
            write_fake_program(&path);
            path
        } else {
            std::path::PathBuf::from("codex")
        };
        let good_key = "__CODEX_HOME__/hooks.json:pre_tool_use:0:0";
        let response = hook_list_response(vec![
            hook_entry(
                good_key,
                &deck_command,
                "__CODEX_HOME__/hooks.json",
                "sha256:deck",
                false,
            ),
            hook_entry(
                "__CODEX_HOME__/hooks.json:pre_tool_use:0:1",
                "/usr/local/bin/foreign-hook",
                "__CODEX_HOME__/hooks.json",
                "sha256:foreign",
                false,
            ),
            hook_entry(
                "/different/home/hooks.json:pre_tool_use:0:0",
                "/opt/dot-agent-deck hook --agent codex",
                "/different/home/hooks.json",
                "sha256:different-home",
                false,
            ),
            hook_entry(
                "__CODEX_HOME__/hooks.json:pre_tool_use:0:2",
                "/opt/dot-agent-deck hook --agent codex",
                "__CODEX_HOME__/hooks.json",
                "sha256:managed",
                true,
            ),
            hook_entry(
                "__CODEX_HOME__/hooks.json:pre_tool_use:0:3",
                "/usr/local/bin/audit --watch dot-agent-deck",
                "__CODEX_HOME__/hooks.json",
                "sha256:mention",
                false,
            ),
            // Issue #730 / auditor finding LOW-1: the deck's verb is a
            // CONVENTION, not a capability — anything able to write into the
            // deck's own hooks.json can end a command with it and be
            // indistinguishable from a deck entry under a suffix test. A trust
            // record is Codex's permission to RUN the command, so the predicate
            // compares against the exact command the install just wrote instead.
            hook_entry(
                "__CODEX_HOME__/hooks.json:pre_tool_use:0:4",
                "/usr/local/bin/not-the-deck hook --agent codex",
                "__CODEX_HOME__/hooks.json",
                "sha256:crafted",
                false,
            ),
        ]);

        let (output, args, _) = run_wrapped_program(
            &program,
            home.path(),
            fixture.path(),
            deck_home.path(),
            &response,
        );

        assert!(output.status.success(), "wrapper failed: {output:?}");
        assert!(
            !args.iter().any(|arg| arg == TRUST_BYPASS_FLAG),
            "the invocation-global bypass must never appear: args={args:?}"
        );
        assert_eq!(
            trust_state_keys(home.path()),
            vec![good_key.replace("__CODEX_HOME__", &home.path().display().to_string())],
            "only the pinned home's unmanaged entry carrying the exact installed deck command \
             may be trusted (launcher={launcher})"
        );
        drop(fake_codex);
    }
}

/// Scenario: Launch Codex identity through bare codex, an absolute codex path, a launcher script, and devbox. Every child must inherit the pinned home and no program form may receive the deleted invocation-global hook-trust bypass.
#[spec("codex/trust/001")]
#[test]
fn codex_trust_001_no_program_form_receives_global_bypass() {
    for program_name in ["codex", "absolute-codex", "launcher.sh", "devbox"] {
        let fixture = test_temp::tempdir().expect("create Codex launcher fixture");
        let home = test_temp::tempdir().expect("create pinned Codex home");
        let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
        seed_durable_binary(deck_home.path());
        let fake_codex = write_fake_codex(fixture.path());
        let program = match program_name {
            "codex" => std::path::PathBuf::from("codex"),
            "absolute-codex" => fake_codex.clone(),
            name => {
                let path = fixture.path().join(name);
                write_fake_program(&path);
                if name == "devbox" {
                    std::path::PathBuf::from(name)
                } else {
                    path
                }
            }
        };

        let (output, args, observed_home) = run_wrapped_program(
            &program,
            home.path(),
            fixture.path(),
            deck_home.path(),
            &hook_list_response(Vec::new()),
        );

        assert!(
            output.status.success(),
            "wrapper failed for {program_name}: {output:?}"
        );
        assert_eq!(
            observed_home,
            home.path().display().to_string(),
            "{program_name} did not inherit the pinned CODEX_HOME"
        );
        assert!(
            !args.iter().any(|arg| arg == TRUST_BYPASS_FLAG),
            "{program_name} received the deleted invocation-global trust bypass: args={args:?}"
        );
    }
}

/// Scenario: Trust one deck hook in a Codex home with an existing commented config and a foreign trust record, repeat the write, then uninstall Codex hooks. Unrelated bytes and the foreign record must survive, the deck table must not duplicate, and uninstall must remove only the deck key.
#[spec("codex/trust/003")]
#[test]
fn codex_trust_003_config_edits_are_preserving_idempotent_and_scoped() {
    let fixture = test_temp::tempdir().expect("create wrapper fixture");
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
    let deck_command = expected_hook_command(
        seed_durable_binary(deck_home.path())
            .to_str()
            .expect("durable path is UTF-8"),
    );
    write_fake_codex(fixture.path());
    let original = "# user comment must survive\nmodel = \"gpt-user-choice\"\n\n[hooks.state.\"foreign-key\"]\nenabled = true\ntrusted_hash = \"sha256:foreign\"\n";
    std::fs::write(home.path().join("config.toml"), original).expect("seed Codex config");
    let deck_key_template = "__CODEX_HOME__/hooks.json:pre_tool_use:0:0";
    let deck_key = deck_key_template.replace("__CODEX_HOME__", &home.path().display().to_string());
    let response = hook_list_response(vec![hook_entry(
        deck_key_template,
        &deck_command,
        "__CODEX_HOME__/hooks.json",
        "sha256:deck",
        false,
    )]);

    for _ in 0..2 {
        let (output, _, _) = run_wrapped_program(
            std::path::Path::new("codex"),
            home.path(),
            fixture.path(),
            deck_home.path(),
            &response,
        );
        assert!(output.status.success(), "wrapper failed: {output:?}");
    }

    let trusted = std::fs::read_to_string(home.path().join("config.toml"))
        .expect("read trusted Codex config");
    assert!(
        trusted.starts_with(original),
        "existing config bytes, comments, and model selection must remain verbatim:\n{trusted}"
    );
    assert_eq!(
        trusted
            .matches(&format!("[hooks.state.\"{deck_key}\"]"))
            .count(),
        1,
        "repeated trust writes must not duplicate the deck table:\n{trusted}"
    );
    assert_eq!(
        trust_state_keys(home.path()),
        vec![deck_key.clone(), "foreign-key".to_string()],
    );

    let path = format!(
        "{}:{}",
        fixture.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let uninstall = run_cli_uninstall(home.path(), &path, &response);
    assert!(
        uninstall.status.success(),
        "Codex hook uninstall failed: {}",
        String::from_utf8_lossy(&uninstall.stderr)
    );
    assert_eq!(
        trust_state_keys(home.path()),
        vec!["foreign-key".to_string()],
        "untrust must remove only the deck-owned key"
    );
}

/// The `$PATH` a CLI fixture hands the child: the stand-in `codex` first, then
/// only the system directories its `sed` needs.
///
/// Never the inherited `$PATH`. A `dot-agent-deck` the host happens to have
/// installed would otherwise be a candidate the resolver could pin, which is
/// exactly what let `codex_hooks_004` pass on a dev box and fail on every CI
/// runner at once (PR #733).
fn fixture_path(fixture_dir: &std::path::Path) -> String {
    format!("{}:/usr/bin:/bin", fixture_dir.display())
}

/// Drive the real `hooks install --agent codex` CLI against an isolated Codex
/// home, an isolated `$HOME` holding a seeded durable deck, and a `codex`
/// app-server stand-in that answers `hooks/list` with `hook_response`.
///
/// Both environment pins are load-bearing, for the reason [`fixture_path`]
/// records: `HOME` anchors the resolver's durable candidate at the seeded one,
/// and a `PATH` built by [`fixture_path`] keeps the host out of the outcome.
/// `hook_response` is the one input that decides which `TrustOutcome` the
/// command reports, which is what `codex_hooks_005` varies; `path` is the other
/// one, since a `PATH` with no `codex` on it reaches the error arm instead
/// (`codex_hooks_006`).
fn run_cli_install(
    codex_home: &std::path::Path,
    deck_home: &std::path::Path,
    path: &str,
    hook_response: &str,
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["hooks", "install", "--agent", "codex"])
        .env("PATH", path)
        .env("HOME", deck_home)
        .env("CODEX_HOME", codex_home)
        .env("CODEX_HOOK_LIST_RESPONSE", hook_response)
        .output()
        .expect("install Codex hooks from CLI")
}

/// Drive the real `hooks uninstall --agent codex` CLI against `codex_home`.
///
/// `path` is the child's whole `$PATH`, because whether a `codex` is reachable
/// on it is the variable: with the fixture directory the stand-in answers
/// `hooks/list` and the trust records are dropped; without it the spawn fails
/// with `NotFound` and the command takes its error arm, which is the shape
/// `codex_hooks_006` needs.
fn run_cli_uninstall(codex_home: &std::path::Path, path: &str, hook_response: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["hooks", "uninstall", "--agent", "codex"])
        .env("PATH", path)
        .env("CODEX_HOME", codex_home)
        .env("CODEX_HOOK_LIST_RESPONSE", hook_response)
        .output()
        .expect("uninstall Codex hooks from CLI")
}

/// The single `Trusted hooks: …` line `hooks install --agent codex` prints, for
/// a run whose `hooks/list` stand-in returns `entries(&deck_command)`.
///
/// The closure receives the exact command the install is about to write, spelled
/// from the durable path seeded inside this fixture — the same value
/// `trust_deck_hooks_in` compares a listed entry against — so a caller can build
/// a listing that matches it, one that deliberately does not, or none at all.
fn install_trust_line(entries: impl FnOnce(&str) -> Vec<Value>) -> String {
    let fixture = test_temp::tempdir().expect("create CLI fixture");
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
    write_fake_codex(fixture.path());
    let deck_command = expected_hook_command(
        seed_durable_binary(deck_home.path())
            .to_str()
            .expect("durable path is UTF-8"),
    );
    let response = hook_list_response(entries(&deck_command));

    let output = run_cli_install(
        home.path(),
        deck_home.path(),
        &fixture_path(fixture.path()),
        &response,
    );

    assert!(
        output.status.success(),
        "hook install must report a trust outcome without failing; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    stdout
        .lines()
        .find(|line| line.starts_with("Trusted hooks:"))
        .unwrap_or_else(|| panic!("hook install printed no trust line at all:\n{stdout}"))
        .to_string()
}

/// A listed entry out of the pinned home's own `hooks.json`, unmanaged, carrying
/// `command` — the shape [`deck_owned_entries`] accepts before it looks at the
/// command at all.
fn own_home_entry(command: &str, index: usize, hash: &str) -> Value {
    hook_entry(
        &format!("__CODEX_HOME__/hooks.json:pre_tool_use:0:{index}"),
        command,
        "__CODEX_HOME__/hooks.json",
        hash,
        false,
    )
}

/// Scenario (PRD #2829): The user's `hooks.json` is a link to a file kept elsewhere with the deck's hook in it, and Codex has recorded trust for that hook. `dot-agent-deck hooks uninstall --agent codex` fails and names the link, and the link, the file and the trust record all stay as they were.
#[test]
fn uninstall_leaves_linked_codex_hooks_and_their_trust_alone() {
    let fixture = test_temp::tempdir().expect("create CLI fixture");
    let home = test_temp::tempdir().expect("create Codex home");
    write_fake_codex(fixture.path());
    let command = expected_hook_command("/opt/deck/dot-agent-deck");
    let kept = fixture.path().join("kept-hooks.json");
    let hooks = serde_json::json!({
        "hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": command}]}]}
    })
    .to_string();
    std::fs::write(&kept, &hooks).unwrap();
    std::os::unix::fs::symlink(&kept, hooks_path(home.path())).unwrap();
    let trust = format!(
        "[hooks.state.\"{}:pre_tool_use:0:0\"]\ntrusted_hash = \"sha256:deck\"\n",
        hooks_path(home.path()).display()
    );
    let config = home.path().join("config.toml");
    std::fs::write(&config, &trust).unwrap();

    let output = run_cli_uninstall(
        home.path(),
        &fixture_path(fixture.path()),
        &hook_list_response(vec![own_home_entry(&command, 0, "sha256:deck")]),
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("is a symlink (left unchanged)"), "{stderr}");
    assert!(hooks_path(home.path()).is_symlink());
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), hooks);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), trust);
}

/// Scenario: Run Codex hook installation against a scratch CODEX_HOME and a separate scratch HOME with a seeded durable deck and deterministic app-server. SessionStart, UserPromptSubmit and Stop must each install one synchronous inbox-capable hook in CODEX_HOME, pin the seeded deck and leave HOME/.codex absent.
#[spec("codex/hooks/004")]
#[test]
fn codex_hooks_004_cli_install_succeeds() {
    let fixture = test_temp::tempdir().expect("create CLI fixture");
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
    write_fake_codex(fixture.path());
    let durable = seed_durable_binary(deck_home.path());

    let output = run_cli_install(
        home.path(),
        deck_home.path(),
        &fixture_path(fixture.path()),
        &hook_list_response(Vec::new()),
    );

    assert!(
        output.status.success(),
        "documented Codex hook install must succeed; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        hooks_path(home.path()).exists(),
        "successful Codex hook install did not create hooks.json"
    );
    let written = std::fs::read_to_string(hooks_path(home.path())).expect("read hooks.json");
    assert!(
        written.contains(durable.to_str().expect("durable path is UTF-8")),
        "the install pinned something other than the durable binary seeded in this fixture, so \
         the test's outcome is being decided by host state:\n{written}"
    );
    let settings: Value = serde_json::from_str(&written).unwrap();
    for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
        let handlers: Vec<_> = settings["hooks"][event]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|rule| rule["hooks"].as_array().unwrap())
            .filter(|handler| {
                handler["command"]
                    .as_str()
                    .is_some_and(|cmd| cmd.ends_with(DECK_COMMAND_SUFFIX))
            })
            .collect();
        assert_eq!(handlers.len(), 1, "one inbox-relevant {event} hook");
        assert_eq!(handlers[0]["type"], "command");
        assert_ne!(
            handlers[0]["async"], true,
            "{event} must return its hand-over synchronously"
        );
    }
    assert!(
        !deck_home.path().join(".codex").exists(),
        "CODEX_HOME confines the install"
    );
}

/// Scenario: Run `dot-agent-deck hooks install --agent codex` three times against fresh isolated homes, varying only what the `codex` app-server stand-in returns from `hooks/list` — the exact command the install just wrote, a deck-signature command that is not it, and nothing at all. The one trust line the command prints must name a different one of the three outcomes each time, and the two zero-trust lines must not be interchangeable.
#[spec("codex/hooks/005")]
#[test]
fn codex_hooks_005_cli_trust_line_names_which_outcome_occurred() {
    // The listing carries the exact command this install wrote, so `Exact`
    // matches it and a trust record is written.
    let trusted =
        install_trust_line(|deck_command| vec![own_home_entry(deck_command, 0, "sha256:deck")]);
    // The listing carries a command out of the deck's own hooks.json ending in
    // the deck's verb — `Signature` finds it, `Exact` does not. Issue #730's own
    // premise: the verb is a convention anyone can write, so this is what "we
    // installed and then could not recognise our own entry" looks like from the
    // CLI.
    let unrecognised = install_trust_line(|_| {
        vec![own_home_entry(
            "/usr/local/bin/not-the-deck hook --agent codex",
            0,
            "sha256:crafted",
        )]
    });
    // Nothing listed at all — the ordinary cause, and the one every machine
    // without Codex hooks hits.
    let nothing = install_trust_line(|_| Vec::new());

    // Trusted: the substance is a non-zero count, so read it back as a number
    // rather than pinning the three-word line.
    let count: usize = trusted
        .trim_start_matches("Trusted hooks:")
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("the trusted branch must report a bare count, got {trusted:?}"));
    assert_eq!(
        count, 1,
        "exactly the one exact-matching entry should have been trusted: {trusted:?}"
    );

    // Unrecognised: names THAT cause, with the count of entries Codex did list,
    // and does not borrow the other zero's sentence. Greptile's finding 3 on PR
    // #1029 was precisely this message naming the wrong cause.
    assert!(
        unrecognised.contains("deck-signature"),
        "the unrecognised branch must name the entries Codex did list as carrying the deck's \
         signature: {unrecognised:?}"
    );
    assert!(
        unrecognised.contains('1'),
        "the unrecognised branch must carry the count of listed deck-signature entries: \
         {unrecognised:?}"
    );
    assert!(
        !unrecognised.contains("no eligible deck hook"),
        "the unrecognised branch must not claim Codex reported nothing eligible — it reported \
         something, and that is the whole difference: {unrecognised:?}"
    );

    // NothingListed: `eligible` is load-bearing (Greptile P2 on PR #1029). The
    // branch cannot tell "Codex listed nothing of ours" from "it listed only
    // entries `deck_owned_entries` rejected", so it may not name either.
    assert!(
        nothing.contains("no eligible deck hook"),
        "the nothing-listed branch must say no ELIGIBLE deck hook, since it cannot know which \
         of its three causes produced the zero: {nothing:?}"
    );
    assert!(
        !nothing.contains("deck-signature"),
        "the nothing-listed branch must not claim Codex listed deck-signature entries: \
         {nothing:?}"
    );

    // And the point of `TrustOutcome` existing at all: three branches, three
    // distinguishable lines.
    assert!(
        trusted != unrecognised && unrecognised != nothing && trusted != nothing,
        "the three trust outcomes must be distinguishable from the CLI alone:\n  \
         trusted={trusted:?}\n  unrecognised={unrecognised:?}\n  nothing={nothing:?}"
    );
}

/// Scenario: Install Codex hooks with a stand-in that reports the exact command the install wrote, so one scoped trust record exists, then run install and uninstall again with a `PATH` carrying no `codex` at all. Both commands must exit 0 and say on stderr that scoped hook trust could not be reached, and the uninstall must still delete the deck's hook definitions — leaving the trust record behind as the orphan its warning is about.
#[spec("codex/hooks/006")]
#[test]
fn codex_hooks_006_unreachable_trust_is_reported_on_both_arms() {
    let fixture = test_temp::tempdir().expect("create CLI fixture");
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
    write_fake_codex(fixture.path());
    let deck_command = expected_hook_command(
        seed_durable_binary(deck_home.path())
            .to_str()
            .expect("durable path is UTF-8"),
    );
    let deck_key_template = "__CODEX_HOME__/hooks.json:pre_tool_use:0:0";
    let deck_key = deck_key_template.replace("__CODEX_HOME__", &home.path().display().to_string());
    let response = hook_list_response(vec![own_home_entry(&deck_command, 0, "sha256:deck")]);

    // Phase 1: an ordinary install with the stand-in reachable, so there IS a
    // scoped trust record for the uninstall below to fail to drop.
    let installed = run_cli_install(
        home.path(),
        deck_home.path(),
        &fixture_path(fixture.path()),
        &response,
    );
    assert!(
        installed.status.success(),
        "seeding install failed: {}",
        String::from_utf8_lossy(&installed.stderr)
    );
    assert_eq!(
        trust_state_keys(home.path()),
        vec![deck_key.clone()],
        "the seeding install must leave exactly one deck trust record to orphan"
    );

    // A `PATH` with nothing on it at all: `Command::new("codex")` then fails
    // with `NotFound`, which is how both trust steps look on a machine where
    // Codex is not installed. An empty directory rather than `/usr/bin:/bin`
    // because a developer may genuinely have `codex` in a system directory, and
    // nothing on either path needs a `PATH` lookup — the deck binary is invoked
    // absolutely and the durable candidate is found through `$HOME`.
    let empty = fixture.path().join("no-codex");
    std::fs::create_dir_all(&empty).expect("create codex-free PATH dir");
    let no_codex = empty.display().to_string();

    // Phase 2: the install-side error arm. Exit 0, because the definitions —
    // what the command promises — were written; the trust failure reaches the
    // user on stderr instead of only through a `tracing::warn!` nobody has a
    // subscriber for.
    let install_err = run_cli_install(home.path(), deck_home.path(), &no_codex, &response);
    assert!(
        install_err.status.success(),
        "a trust failure must not fail the documented install: {}",
        String::from_utf8_lossy(&install_err.stderr)
    );
    let install_stderr = String::from_utf8_lossy(&install_err.stderr).into_owned();
    assert!(
        install_stderr.contains("scoped hook trust could not be recorded"),
        "the install error arm must say on stderr that trust was not recorded: \
         {install_stderr:?}"
    );
    assert!(
        !String::from_utf8_lossy(&install_err.stdout).contains("Trusted hooks:"),
        "the error arm has no trust outcome to report on stdout — it is not a zero, it is an \
         unknown"
    );

    // Phase 3: the uninstall-side error arm, fourteen lines away in the same
    // file and silent until issue #1027 item 4. Same exit code, same channel,
    // and the definitions still go.
    let uninstalled = run_cli_uninstall(home.path(), &no_codex, &response);
    assert!(
        uninstalled.status.success(),
        "a trust-drop failure must not fail the documented uninstall: {}",
        String::from_utf8_lossy(&uninstalled.stderr)
    );
    let uninstall_stderr = String::from_utf8_lossy(&uninstalled.stderr).into_owned();
    assert!(
        uninstall_stderr.contains("scoped hook trust could not be dropped"),
        "the uninstall error arm must say on stderr that trust was not dropped: \
         {uninstall_stderr:?}"
    );
    let remaining =
        std::fs::read_to_string(hooks_path(home.path())).expect("read hooks.json after uninstall");
    assert!(
        !remaining.contains(DECK_COMMAND_SUFFIX),
        "uninstall must still remove the deck's hook definitions:\n{remaining}"
    );
    // The residue the warning exists to name: definitions gone, trust row still
    // there. Asserted because it is why the message is worth printing, not
    // because it is desirable. Issue #1027 item 1's collection does not reach
    // it: that sweep runs only from an install whose listing names the deck's
    // current hook, and an uninstall has none (`codex_trust_006` covers it).
    assert_eq!(
        trust_state_keys(home.path()),
        vec![deck_key],
        "the trust record the uninstall could not reach is left behind, which is exactly what \
         the warning tells the user"
    );
}

/// The trust key Codex 0.149.0 addresses a grant by, reproduced here rather
/// than imported: `<sourcePath>:<event_snake>:<group_idx>:<handler_idx>`, where
/// `group_idx` is the rule's index in the event array and `handler_idx` the
/// handler's index inside that rule. Spelled out in the test so an assertion
/// about positions reads as the thing Codex actually keys on (issue #1034).
fn trust_keys_for(home: &std::path::Path, event_snake: &str, event: &str) -> Vec<String> {
    let root = read_hooks(home);
    let mut keys = Vec::new();
    let Some(rules) = root["hooks"][event].as_array() else {
        return keys;
    };
    for (group_idx, rule) in rules.iter().enumerate() {
        let Some(handlers) = rule["hooks"].as_array() else {
            continue;
        };
        for (handler_idx, handler) in handlers.iter().enumerate() {
            let command = handler["command"].as_str().unwrap_or("<no string command>");
            keys.push(format!(
                "{}/hooks.json:{event_snake}:{group_idx}:{handler_idx} -> {command}",
                home.display()
            ));
        }
    }
    keys
}

/// Scenario: Seed a Codex home the way a user's own file really looks — the deck's rule first and the user's own hook appended after it, both in the same shared `hooks.json` — then run the deck's install over it twice. Every position the user's handler occupies must be byte-identical before and after, because Codex addresses a trust grant by that position and moving it silently untrusts their hook.
#[spec("codex/hooks/007")]
#[test]
fn codex_hooks_007_install_leaves_a_users_hook_at_its_trust_key() {
    let home = test_temp::tempdir().expect("create Codex home");

    // The shape the defect needs, and the shape a real file takes: the deck
    // installs first, the user appends their own hook afterwards. Two of them,
    // in the two arrangements Codex indexes differently — a rule of their own
    // (a `group_idx` after the deck's) and a handler sharing the deck's rule
    // object (a `handler_idx` after the deck's), which is what a user editing
    // `hooks.json` by hand naturally produces.
    write_hooks(
        home.path(),
        &json!({
            "hooks": {
                "PreToolUse": [
                    { "hooks": [
                        // Seeded as the command this install would itself write,
                        // so the refresh is a genuine no-op on the string and
                        // the comparison below is about POSITION alone. Seeding
                        // a hand-spelled equivalent would make the test pass
                        // only while `build_command` happens not to quote.
                        { "type": "command", "command": expected_hook_command(DECK_BINARY) },
                        { "type": "command", "command": "/usr/local/bin/my-audit.sh" },
                    ] },
                    { "matcher": "Bash", "hooks": [
                        { "type": "command", "command": "/usr/bin/env USER_HOOK=1" },
                    ] },
                ],
            }
        }),
    );
    let before = trust_keys_for(home.path(), "pre_tool_use", "PreToolUse");

    install_to(home.path(), DECK_BINARY).expect("first install");
    let after_one = trust_keys_for(home.path(), "pre_tool_use", "PreToolUse");
    install_to(home.path(), DECK_BINARY).expect("second install");
    let after_two = trust_keys_for(home.path(), "pre_tool_use", "PreToolUse");

    // Measured against real codex-cli 0.149.0 before this fix: the user's
    // `/usr/bin/env USER_HOOK=1` went from `pre_tool_use:1:0 trustStatus:
    // trusted` to `pre_tool_use:0:0 trustStatus: modified` after ONE install,
    // having been moved onto the deck's own stale record at the key it landed
    // on. Their own record did not survive as an orphan either: the deck's rule
    // took over `:1:0`, and the trust write updates whatever row is already at
    // a key, so the user's hash was gone from `[hooks.state]` entirely.
    assert_eq!(
        after_one, before,
        "install moved a hook to a different Codex trust key, so the grant the user made no \
         longer binds to their handler (issue #1034)"
    );
    assert_eq!(
        after_two, after_one,
        "the second install moved something the first did not — the property has to hold on \
         every launch, not just converge after one"
    );
    // Non-vacuity: the fixture really does hold the two positions the defect
    // needs, so the equality above is not comparing two empty vectors.
    assert_eq!(
        before.len(),
        3,
        "fixture must carry the deck's handler plus a user handler AFTER it in the same rule and \
         a user rule AFTER the deck's: {before:?}"
    );
    assert!(
        before[1].ends_with("/usr/local/bin/my-audit.sh")
            && before[2].ends_with("/usr/bin/env USER_HOOK=1"),
        "fixture must place both user handlers after the deck's: {before:?}"
    );
    // And the install still did its job: exactly one deck command, refreshed
    // where it already sat rather than appended beside the old one.
    assert_eq!(
        deck_commands_for(home.path(), "PreToolUse"),
        vec![expected_hook_command(DECK_BINARY)],
        "the deck's own command must be present exactly once, refreshed in place"
    );
}

/// Scenario: Seed a Codex home holding two of this binary's own deck rules — the duplicate shape only a pre-fix install could leave behind — with a user's hook sitting between them, then install once. The surplus deck rule must go while the user's handler keeps the exact `group_idx` it started with, and the trailing rule it vacated is dropped.
#[spec("codex/hooks/008")]
#[test]
fn codex_hooks_008_a_surplus_deck_rule_is_dropped_without_moving_the_user() {
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_command = format!("{DECK_BINARY} {DECK_COMMAND_SUFFIX}");
    write_hooks(
        home.path(),
        &json!({
            "hooks": {
                "PreToolUse": [
                    { "hooks": [ { "type": "command", "command": deck_command } ] },
                    { "hooks": [ { "type": "command", "command": "/usr/bin/env USER_HOOK=1" } ] },
                    { "hooks": [ { "type": "command", "command": deck_command } ] },
                ],
            }
        }),
    );

    install_to(home.path(), DECK_BINARY).expect("install");

    let root = read_hooks(home.path());
    let rules = root["hooks"]["PreToolUse"]
        .as_array()
        .expect("PreToolUse array");
    assert_eq!(
        deck_commands_for(home.path(), "PreToolUse"),
        vec![expected_hook_command(DECK_BINARY)],
        "the surplus copy of this binary's own rule must be removed"
    );
    // The point of the test: the user was at `group_idx` 1 and is still at
    // `group_idx` 1. The rule the surplus emptied is TRAILING, so it is dropped
    // (PRD #1487) — nothing follows it to re-key. An emptied rule with anything
    // after it is kept instead; `agent_hook_config`'s consolidation tests pin
    // that half.
    assert_eq!(
        rules[1]["hooks"][0]["command"],
        json!("/usr/bin/env USER_HOOK=1"),
        "the user's rule must keep the group_idx Codex keyed their trust record to: {rules:?}"
    );
    assert_eq!(
        rules.len(),
        2,
        "a trailing rule the surplus handler vacated is dropped: {rules:?}"
    );
}

/// Scenario: Install over a Codex home holding the deck's command in the legacy flat `{"command": …}` rule shape, in the two arrangements that get opposite answers — the flat rule reached before any nested deck handler, and one reached after it. The first must fall back to the old strip-then-append path and the second must be swept, and neither may leave a second deck command behind.
#[spec("codex/hooks/009")]
#[test]
fn codex_hooks_009_a_legacy_flat_deck_rule_is_swept_without_disturbing_the_nested_ones() {
    let deck_command = format!("{DECK_BINARY} {DECK_COMMAND_SUFFIX}");
    let flat = json!({ "command": deck_command });
    let nested = json!({ "hooks": [ { "type": "command", "command": deck_command } ] });
    let user = json!({ "hooks": [ { "type": "command", "command": "/usr/bin/env USER_HOOK=1" } ] });

    // Arm 1 — the flat rule comes FIRST, so no position is claimed and the whole
    // array goes back to the pre-#1034 path. The user's index is not preserved
    // here and that is the documented trade: the Codex adapter never writes a
    // flat rule, so this shape is a hand-edit no probe covers.
    let home = test_temp::tempdir().expect("create Codex home");
    write_hooks(
        home.path(),
        &json!({ "hooks": { "PreToolUse": [flat.clone(), user.clone(), nested.clone()] } }),
    );
    install_to(home.path(), DECK_BINARY).expect("install over a leading flat rule");
    assert_eq!(
        deck_commands_for(home.path(), "PreToolUse"),
        vec![expected_hook_command(DECK_BINARY)],
        "a leading flat deck rule must not survive beside the refreshed one"
    );

    // Arm 2 — the flat rule comes AFTER a nested one, so the nested one is
    // claimed and refreshed in place and the flat one is surplus. Removing it
    // is measurably safe rather than hopefully so: a rule with no `hooks` array
    // contributes no listed entry at all on 0.149.0, so it holds no trust key
    // and taking its `command` out moves nothing.
    let home = test_temp::tempdir().expect("create Codex home");
    write_hooks(
        home.path(),
        &json!({ "hooks": { "PreToolUse": [nested, user, flat] } }),
    );
    install_to(home.path(), DECK_BINARY).expect("install over a trailing flat rule");
    assert_eq!(
        deck_commands_for(home.path(), "PreToolUse"),
        vec![expected_hook_command(DECK_BINARY)],
        "a trailing flat deck rule must be swept out of a file the deck keeps tidy"
    );
    let rules = read_hooks(home.path())["hooks"]["PreToolUse"]
        .as_array()
        .expect("PreToolUse array")
        .clone();
    assert_eq!(
        rules[1]["hooks"][0]["command"],
        json!("/usr/bin/env USER_HOOK=1"),
        "the user keeps the group_idx their trust record is keyed to: {rules:?}"
    );
    assert_eq!(
        rules.len(),
        2,
        "a trailing rule the flat command vacated is dropped, moving nothing (PRD #1487): {rules:?}"
    );
}

/// Scenario: Seed one Codex rule holding the deck's command twice with the user's own handler last — the shape where dropping the surplus copy would slide the user's handler down a slot — then install. The user's handler must keep `handler_idx` 2, because Codex keys their trust record to it.
#[spec("codex/hooks/010")]
#[test]
fn codex_hooks_010_a_surplus_handler_is_not_dropped_out_from_under_a_user() {
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_command = expected_hook_command(DECK_BINARY);
    write_hooks(
        home.path(),
        &json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [
                        { "type": "command", "command": deck_command },
                        { "type": "command", "command": deck_command },
                        { "type": "command", "command": "/usr/bin/env USER_HOOK=1" },
                    ]
                }]
            }
        }),
    );
    let before = trust_keys_for(home.path(), "pre_tool_use", "PreToolUse");

    install_to(home.path(), DECK_BINARY).expect("install");

    let after = trust_keys_for(home.path(), "pre_tool_use", "PreToolUse");
    // Greptile's P1 on PR #1166. The first draft of the in-place refresh removed
    // every surplus copy wherever it sat, which slid this user's handler from
    // `pre_tool_use:0:2` to `:0:1` — the same re-keying the whole change exists
    // to stop, one level down from the `group_idx` it had already fixed. The
    // surplus copy is kept and refreshed instead: the deck's own hook firing
    // twice is the cheaper side of the trade against losing a user's grant.
    assert_eq!(
        after, before,
        "dropping a surplus deck handler must not slide a user's handler down a slot"
    );
    let rules = read_hooks(home.path())["hooks"]["PreToolUse"]
        .as_array()
        .expect("PreToolUse array")
        .clone();
    assert_eq!(
        rules[0]["hooks"][2]["command"],
        json!("/usr/bin/env USER_HOOK=1"),
        "the user's handler must still be the third: {rules:?}"
    );
    // The kept copy is REFRESHED, not merely left: a stale dead pin left in
    // place is an exec failure on every event, where a duplicate is not.
    for index in [0usize, 1] {
        assert_eq!(
            rules[0]["hooks"][index]["command"],
            json!(deck_command),
            "both surviving deck handlers must carry the current command: {rules:?}"
        );
    }
}

/// Scenario: Seed a rule whose trailing handlers are all the deck's own surplus copies, with nothing of the user's after them, then install. Those copies must actually be removed, so the tail rule is a real sweep rather than a blanket refusal to tidy.
#[spec("codex/hooks/011")]
#[test]
fn codex_hooks_011_a_trailing_surplus_handler_is_still_swept() {
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_command = expected_hook_command(DECK_BINARY);
    write_hooks(
        home.path(),
        &json!({
            "hooks": {
                "PreToolUse": [{
                    "hooks": [
                        { "type": "command", "command": deck_command },
                        { "type": "command", "command": "/usr/bin/env USER_HOOK=1" },
                        { "type": "command", "command": deck_command },
                        { "type": "command", "command": deck_command },
                    ]
                }]
            }
        }),
    );

    install_to(home.path(), DECK_BINARY).expect("install");

    let rules = read_hooks(home.path())["hooks"]["PreToolUse"]
        .as_array()
        .expect("PreToolUse array")
        .clone();
    let handlers = rules[0]["hooks"].as_array().expect("handlers").clone();
    assert_eq!(
        handlers.len(),
        2,
        "both trailing surplus copies must go — nothing of the user's follows them: {rules:?}"
    );
    assert_eq!(handlers[0]["command"], json!(deck_command));
    assert_eq!(
        handlers[1]["command"],
        json!("/usr/bin/env USER_HOOK=1"),
        "the user's handler keeps handler_idx 1: {rules:?}"
    );
}

/// Run the real wrapper around `program` inside a deck-managed pane (a pane id
/// is set, so the trust step runs), with `path` as its WHOLE `$PATH` and a real
/// hook socket collecting every event it emits.
///
/// `path` is the variable issue #559 turns on: the trust step shells a bare
/// `codex app-server` resolved against the WRAPPER's `$PATH`, so a `codex` that
/// exists only inside the launcher (`devbox run codex-big`) is `NotFound` there.
/// Everything else is [`run_wrapped_program`]'s isolation — a seeded durable
/// deck in `deck_home`, a pinned `CODEX_HOME` — for the same reasons.
fn run_wrapped_program_collecting_events(
    program: &std::path::Path,
    codex_home: &std::path::Path,
    fixture_dir: &std::path::Path,
    deck_home: &std::path::Path,
    hook_response: &str,
    path: &str,
) -> (Output, Vec<dot_agent_deck::event::AgentEvent>) {
    run_wrapped_command_collecting_events(
        &[program.as_os_str()],
        codex_home,
        fixture_dir,
        deck_home,
        hook_response,
        path,
    )
}

/// [`run_wrapped_program_collecting_events`] for a whole wrapped command — a
/// program and its arguments — rather than a lone program.
fn run_wrapped_command_collecting_events(
    command: &[&std::ffi::OsStr],
    codex_home: &std::path::Path,
    fixture_dir: &std::path::Path,
    deck_home: &std::path::Path,
    hook_response: &str,
    path: &str,
) -> (Output, Vec<dot_agent_deck::event::AgentEvent>) {
    use std::io::Read as _;

    let socket = fixture_dir.join("hook.sock");
    let listener =
        std::os::unix::net::UnixListener::bind(&socket).expect("bind wrapper event socket");
    let output = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["wrap", "--agent", "codex", "--"])
        .args(command)
        .env("PATH", path)
        .env("HOME", deck_home)
        .env("CODEX_HOME", codex_home)
        .env("CODEX_ARGS_RECORD", fixture_dir.join("args.txt"))
        .env("CODEX_HOME_RECORD", fixture_dir.join("home.txt"))
        .env("CODEX_HOOK_LIST_RESPONSE", hook_response)
        .env("DOT_AGENT_DECK_PANE_ID", "codex-prompt-reports-pane")
        .env("DOT_AGENT_DECK_AGENT_ID", "codex-prompt-reports-agent")
        .env("DOT_AGENT_DECK_SOCKET", &socket)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run wrapper collecting its events");
    // The pipe path sends every event synchronously before the wrapper exits,
    // so each one is already a queued connection by now.
    listener
        .set_nonblocking(true)
        .expect("make wrapper event listener nonblocking");
    let mut events = Vec::new();
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .expect("read the queued event blocking");
                let mut json = String::new();
                stream
                    .read_to_string(&mut json)
                    .expect("read wrapper event");
                events.push(serde_json::from_str(json.trim()).expect("parse wrapper event"));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => panic!("accept wrapper event: {error}"),
        }
    }
    (output, events)
}

/// The deck's own `UserPromptSubmit` entry as Codex lists it, with the user's
/// `/hooks` toggle set to `enabled`.
fn prompt_hook_entry(command: &str, enabled: bool) -> Value {
    let mut entry = hook_entry(
        "__CODEX_HOME__/hooks.json:user_prompt_submit:0:0",
        command,
        "__CODEX_HOME__/hooks.json",
        "sha256:deck-prompt",
        false,
    );
    entry["eventName"] = json!("userPromptSubmit");
    entry["enabled"] = json!(enabled);
    entry
}

/// Scenario: Run the real wrapper in a deck-managed pane around a Codex launcher script three times, collecting every event it emits: with a `codex` app-server stand-in on its PATH that lists the deck's prompt hook switched on, with no `codex` on its PATH at all (a launcher like `devbox run codex-big` whose `codex` exists only inside it), and with the stand-in listing the prompt hook switched OFF in Codex's `/hooks` browser. The first run records trust and must declare nothing. The other two leave no prompt hook that will run, so every event they emit must declare that no submitted-prompt report will come from this pane.
#[spec("codex/trust/005")]
#[test]
fn codex_trust_005_untrusted_hooks_are_declared_on_every_wrapper_event() {
    use dot_agent_deck::event::WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Case {
        /// The healthy wrapped Codex: prompt hook listed, on, and trusted.
        PromptHookTrusted,
        /// Issue #559's PATH shape: no `codex` for the trust step to run.
        NoCodexOnPath,
        /// Trust recorded, but only for a hook that is not the prompt hook —
        /// the prompt hook is listed and switched off (Qodo on PR #1390).
        PromptHookDisabled,
    }

    for case in [
        Case::PromptHookTrusted,
        Case::NoCodexOnPath,
        Case::PromptHookDisabled,
    ] {
        let fixture = test_temp::tempdir().expect("create wrapper fixture");
        let home = test_temp::tempdir().expect("create Codex home");
        let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
        let deck_command = expected_hook_command(
            seed_durable_binary(deck_home.path())
                .to_str()
                .expect("durable path is UTF-8"),
        );
        let fake_codex = write_fake_codex(fixture.path());
        let launcher = fixture.path().join("launcher.sh");
        write_fake_program(&launcher);
        let response = hook_list_response(vec![
            own_home_entry(&deck_command, 0, "sha256:deck"),
            prompt_hook_entry(&deck_command, case != Case::PromptHookDisabled),
        ]);
        let path = if case == Case::NoCodexOnPath {
            // The system directories only: no `codex` anywhere, as on a host
            // where it is reachable solely through the launcher.
            std::fs::remove_file(&fake_codex).expect("take codex off the wrapper's PATH");
            "/usr/bin:/bin".to_string()
        } else {
            fixture_path(fixture.path())
        };

        let (output, events) = run_wrapped_program_collecting_events(
            &launcher,
            home.path(),
            fixture.path(),
            deck_home.path(),
            &response,
            &path,
        );

        assert!(output.status.success(), "wrapper failed: {output:?}");
        let trust_recorded = home.path().join("config.toml").exists();
        assert_eq!(
            trust_recorded,
            case != Case::NoCodexOnPath,
            "precondition ({case:?}): whether the trust step recorded anything; stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            events.len() >= 2,
            "expected at least the fork-time start and the exit-time event; events={events:?}"
        );
        let declaring: Vec<bool> = events
            .iter()
            .map(|event| {
                event
                    .metadata
                    .contains_key(WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY)
            })
            .collect();
        if case == Case::PromptHookTrusted {
            assert!(
                declaring.iter().all(|declared| !declared),
                "a wrapper that got Codex's prompt hook trusted must declare nothing: Codex's \
                 own UserPromptSubmit will report, and declaring otherwise would take every \
                 healthy Codex pane's retry away; events={events:?}"
            );
        } else {
            assert!(
                declaring.iter().all(|declared| *declared),
                "{case:?}: a wrapper whose prompt hook will not run must say so on EVERY event \
                 — the fork-time start included, since it is the first thing the deck learns \
                 the pane is Codex from — or the deck reads the pane as able to confirm a \
                 delivery and types a delivered prompt in again (issue #559); events={events:?}"
            );
        }
    }
}

/// Scenario: Run the real wrapper in a deck-managed pane, with a `codex` app-server stand-in on its PATH that lists the deck's prompt hook switched on, around Codex launch commands that set their own `CODEX_HOME` or change directory before the launcher runs: `CODEX_HOME=… launcher` and `cd … && launcher` under `/bin/sh -c` (the shape a deck pane launches them in), and `env CODEX_HOME=… launcher`. Trust is recorded for the home and directory the wrapper knows, but Codex may load another, so every event each run emits must declare that no submitted-prompt report will come. A control runs the launcher under `/bin/sh -c` with nothing that re-homes it and must declare nothing.
#[spec("codex/trust/010")]
#[test]
fn codex_trust_010_a_command_that_rehomes_codex_declares_prompt_reports_unavailable() {
    use dot_agent_deck::event::WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Case {
        /// `/bin/sh -c "<launcher>"`: a shell, but nothing that moves Codex.
        ShellOnly,
        /// `/bin/sh -c "CODEX_HOME=<elsewhere> <launcher>"` (issue #1685's
        /// assignment shape).
        ShellAssignment,
        /// `/bin/sh -c "cd <elsewhere> && <launcher>"` (issue #1685's compound).
        ShellCd,
        /// `env CODEX_HOME=<elsewhere> <launcher>`, a plain argv.
        EnvAssignment,
    }

    for case in [
        Case::ShellOnly,
        Case::ShellAssignment,
        Case::ShellCd,
        Case::EnvAssignment,
    ] {
        let fixture = test_temp::tempdir().expect("create wrapper fixture");
        let home = test_temp::tempdir().expect("create Codex home");
        let elsewhere = test_temp::tempdir().expect("create the home or directory Codex moves to");
        let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
        let deck_command = expected_hook_command(
            seed_durable_binary(deck_home.path())
                .to_str()
                .expect("durable path is UTF-8"),
        );
        write_fake_codex(fixture.path());
        let launcher = fixture.path().join("launcher.sh");
        write_fake_program(&launcher);
        let response = hook_list_response(vec![
            own_home_entry(&deck_command, 0, "sha256:deck"),
            prompt_hook_entry(&deck_command, true),
        ]);
        let launcher_str = launcher.to_str().expect("launcher path is UTF-8");
        let elsewhere_str = elsewhere.path().to_str().expect("elsewhere is UTF-8");
        let command: Vec<String> = match case {
            Case::ShellOnly => vec!["/bin/sh".into(), "-c".into(), launcher_str.into()],
            Case::ShellAssignment => vec![
                "/bin/sh".into(),
                "-c".into(),
                format!("CODEX_HOME={elsewhere_str} {launcher_str}"),
            ],
            Case::ShellCd => vec![
                "/bin/sh".into(),
                "-c".into(),
                format!("cd {elsewhere_str} && {launcher_str}"),
            ],
            Case::EnvAssignment => vec![
                "env".into(),
                format!("CODEX_HOME={elsewhere_str}"),
                launcher_str.into(),
            ],
        };
        let command: Vec<&std::ffi::OsStr> = command.iter().map(std::ffi::OsStr::new).collect();

        let (output, events) = run_wrapped_command_collecting_events(
            &command,
            home.path(),
            fixture.path(),
            deck_home.path(),
            &response,
            &fixture_path(fixture.path()),
        );

        assert!(
            output.status.success(),
            "wrapper failed ({case:?}): {output:?}"
        );
        assert!(
            home.path().join("config.toml").exists(),
            "precondition ({case:?}): the trust step recorded trust for the prompt hook in the \
             wrapper's own home, so only the command can decide the outcome; stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            events.len() >= 2,
            "expected at least the fork-time start and the exit-time event; events={events:?}"
        );
        let declaring: Vec<bool> = events
            .iter()
            .map(|event| {
                event
                    .metadata
                    .contains_key(WRAPPER_PROMPT_REPORTS_UNAVAILABLE_METADATA_KEY)
            })
            .collect();
        if case == Case::ShellOnly {
            assert!(
                declaring.iter().all(|declared| !declared),
                "a shell that leaves Codex's home and directory alone must declare nothing, or \
                 every pane launched through a shell loses its retry; events={events:?}"
            );
        } else {
            assert!(
                declaring.iter().all(|declared| *declared),
                "{case:?}: the command can start Codex in a home or directory the wrapper did \
                 not install and trust its hooks for, so every event must say no submitted-prompt \
                 report can be counted on (issue #1703); events={events:?}"
            );
        }
    }
}

/// A `hooks/list` reply like [`hook_list_response`], but carrying `warnings`.
///
/// Codex reports a hook it could not load through `warnings` (and `errors`)
/// while still answering successfully, so a listing that carries one may be
/// missing positions that are really in the file (issue #1027).
fn hook_list_response_with_warnings(entries: Vec<Value>, warnings: Vec<&str>) -> String {
    json!({
        "id": 2,
        "result": {
            "data": [{
                "cwd": "/workspace",
                "hooks": entries,
                "warnings": warnings,
                "errors": []
            }]
        }
    })
    .to_string()
}

/// Every `[hooks.state]` record in `home`'s `config.toml`, as `key -> trusted_hash`
/// (an empty hash for a record that carries none).
fn trust_state_hashes(home: &std::path::Path) -> std::collections::BTreeMap<String, String> {
    let contents =
        std::fs::read_to_string(home.join("config.toml")).expect("read Codex config.toml");
    let root: toml::Value = toml::from_str(&contents).expect("parse Codex config.toml");
    root.get("hooks")
        .and_then(|value| value.get("state"))
        .and_then(toml::Value::as_table)
        .expect("config.toml has [hooks.state] entries")
        .iter()
        .map(|(key, record)| {
            let hash = record
                .get("trusted_hash")
                .and_then(toml::Value::as_str)
                .unwrap_or_default()
                .to_string();
            (key.clone(), hash)
        })
        .collect()
}

/// Scenario: Seed a Codex home whose `config.toml` already holds trust records left behind at positions the deck's hook no longer occupies, next to records belonging to the user, to an older deck build and to another Codex home, then run `dot-agent-deck hooks install --agent codex` against a stand-in listing the deck's hook and one user hook. Only the deck's own stale records — at an unlisted position, in this home's `hooks.json`, carrying the hash of the deck's current hook — must be removed; every other record must survive, and nothing at all is removed when the listing carries a warning.
#[spec("codex/trust/006")]
#[test]
fn codex_trust_006_only_the_decks_own_stale_trust_records_are_collected() {
    let deck_hash = "sha256:deck";
    let run = |warnings: Vec<&str>| {
        let fixture = test_temp::tempdir().expect("create CLI fixture");
        let home = test_temp::tempdir().expect("create Codex home");
        let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
        write_fake_codex(fixture.path());
        let deck_command = expected_hook_command(
            seed_durable_binary(deck_home.path())
                .to_str()
                .expect("durable path is UTF-8"),
        );
        let ours = format!("{}/hooks.json", home.path().display());
        let key = |position: &str| format!("{ours}:{position}");
        // The user's hook is in the SAME shared hooks.json as the deck's, which is
        // why neither position alone nor hash alone may decide a deletion.
        let user_entry = hook_entry(
            "__CODEX_HOME__/hooks.json:pre_tool_use:1:0",
            "/usr/bin/env USER_HOOK=1",
            "__CODEX_HOME__/hooks.json",
            "sha256:user",
            false,
        );
        let seeded = format!(
            "model = \"gpt-user-choice\"\n\n\
             [hooks.state.\"{current}\"]\ntrusted_hash = \"{deck_hash}\"\n\n\
             [hooks.state.\"{listed_with_deck_hash}\"]\ntrusted_hash = \"{deck_hash}\"\n\n\
             [hooks.state.\"{stale_table}\"]\ntrusted_hash = \"{deck_hash}\"\n\n\
             [hooks.state.\"{users_own}\"]\ntrusted_hash = \"sha256:user-earlier\"\n\n\
             [hooks.state.\"{older_deck}\"]\ntrusted_hash = \"sha256:older-deck-build\"\n\n\
             [hooks.state.\"{other_home}\"]\ntrusted_hash = \"{deck_hash}\"\n\n\
             [hooks.state]\n\"{stale_inline}\" = {{ enabled = false, trusted_hash = \"{deck_hash}\" }}\n\
             \"not-a-codex-key\" = {{ trusted_hash = \"{deck_hash}\" }}\n",
            current = key("pre_tool_use:0:0"),
            listed_with_deck_hash = key("pre_tool_use:1:0"),
            stale_table = key("pre_tool_use:2:0"),
            users_own = key("pre_tool_use:0:1"),
            older_deck = key("stop:4:0"),
            other_home = "/elsewhere/.codex/hooks.json:pre_tool_use:2:0",
            stale_inline = key("stop:3:0"),
        );
        std::fs::write(home.path().join("config.toml"), &seeded).expect("seed Codex config");
        let response = hook_list_response_with_warnings(
            vec![own_home_entry(&deck_command, 0, deck_hash), user_entry],
            warnings,
        );

        let output = run_cli_install(
            home.path(),
            deck_home.path(),
            &fixture_path(fixture.path()),
            &response,
        );
        assert!(
            output.status.success(),
            "hook install failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let after = trust_state_hashes(home.path());
        let keys: Vec<String> = after.keys().cloned().collect();
        let names = [
            ("current", key("pre_tool_use:0:0")),
            ("listed_with_deck_hash", key("pre_tool_use:1:0")),
            ("stale_table", key("pre_tool_use:2:0")),
            ("stale_inline", key("stop:3:0")),
            ("users_own", key("pre_tool_use:0:1")),
            ("older_deck", key("stop:4:0")),
            (
                "other_home",
                "/elsewhere/.codex/hooks.json:pre_tool_use:2:0".to_string(),
            ),
            ("not_a_codex_key", "not-a-codex-key".to_string()),
        ];
        let present: Vec<&str> = names
            .iter()
            .filter(|(_, key)| keys.contains(key))
            .map(|(name, _)| *name)
            .collect();
        let config = std::fs::read_to_string(home.path().join("config.toml"))
            .expect("read Codex config.toml");
        (present, config)
    };

    // A clean listing: the deck's two stale records go, everything else stays.
    let (present, config) = run(Vec::new());
    assert_eq!(
        present,
        vec![
            "current",
            "listed_with_deck_hash",
            "users_own",
            "older_deck",
            "other_home",
            "not_a_codex_key",
        ],
        "only the deck's own stale records may be collected — a user's record in the same \
         file, a deck-hash record at a position Codex still lists, an older deck build's record \
         and another home's record must all survive:\n{config}"
    );
    assert!(
        config.starts_with("model = \"gpt-user-choice\"\n"),
        "the rest of the user's config must be left alone:\n{config}"
    );

    // Control: the same seed, but Codex reported a warning, so the listing may be
    // missing positions that are really in the file. Nothing is collected.
    let (present, config) = run(vec!["hooks.json: unsupported handler type"]);
    assert_eq!(
        present,
        vec![
            "current",
            "listed_with_deck_hash",
            "stale_table",
            "stale_inline",
            "users_own",
            "older_deck",
            "other_home",
            "not_a_codex_key",
        ],
        "a listing that carries a warning is not evidence a position is gone, so no record may \
         be collected from it:\n{config}"
    );
}

/// Scenario: A user has turned the deck's own Codex `PreToolUse` hook off in Codex's `/hooks` list (`enabled = false` on its trust record), then runs `dot-agent-deck hooks install --agent codex`. The hook must stay off while its trust is refreshed, and the command must tell the user, by event name, that the deck's hook is turned off in Codex; with the hook on, no such note appears.
#[spec("codex/hooks/012")]
#[test]
fn codex_hooks_012_install_names_a_deck_hook_the_user_turned_off() {
    let run = |enabled: bool| {
        let fixture = test_temp::tempdir().expect("create CLI fixture");
        let home = test_temp::tempdir().expect("create Codex home");
        let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
        write_fake_codex(fixture.path());
        let deck_command = expected_hook_command(
            seed_durable_binary(deck_home.path())
                .to_str()
                .expect("durable path is UTF-8"),
        );
        let deck_key = format!("{}/hooks.json:pre_tool_use:0:0", home.path().display());
        std::fs::write(
            home.path().join("config.toml"),
            format!(
                "[hooks.state.\"{deck_key}\"]\nenabled = {enabled}\ntrusted_hash = \"sha256:stale\"\n"
            ),
        )
        .expect("seed Codex config");
        let mut entry = own_home_entry(&deck_command, 0, "sha256:deck");
        entry["enabled"] = json!(enabled);
        let log = fixture.path().join("deck.log");
        let output = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .args(["hooks", "install", "--agent", "codex"])
            .env("PATH", fixture_path(fixture.path()))
            .env("HOME", deck_home.path())
            .env("CODEX_HOME", home.path())
            .env("CODEX_HOOK_LIST_RESPONSE", hook_list_response(vec![entry]))
            .env("DOT_AGENT_DECK_LOG", &log)
            .output()
            .expect("install Codex hooks from CLI");
        assert!(
            output.status.success(),
            "hook install failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let config = std::fs::read_to_string(home.path().join("config.toml"))
            .expect("read Codex config.toml");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        (config, stdout, log)
    };

    let (config, stdout, log) = run(false);
    assert!(
        config.contains("enabled = false") && config.contains("trusted_hash = \"sha256:deck\""),
        "the user's `enabled = false` must survive while the hash is refreshed:\n{config}"
    );
    let note = stdout
        .lines()
        .find(|line| line.contains("turned off"))
        .unwrap_or_else(|| {
            panic!("install must tell the user the deck's hook is turned off:\n{stdout}")
        });
    assert!(
        note.contains("PreToolUse"),
        "the note must name the hook by its event: {note:?}"
    );
    assert!(
        stdout.lines().any(|line| line == "Trusted hooks: 1"),
        "the trust count line must stay a bare count: {stdout}"
    );
    assert!(
        log.contains("WARN") && log.contains("turned off"),
        "a warn-level log line must record the turned-off deck hook:\n{log}"
    );

    // Control: the same install with the hook switched on says nothing about it.
    let (_, stdout, _) = run(true);
    assert!(
        !stdout.contains("turned off"),
        "no note may appear when the deck's hooks are on:\n{stdout}"
    );
}

/// Scenario: Seed a Codex home whose `hooks.json` holds three user rules under `PreToolUse` and whose `config.toml` holds two records carrying the deck's hash at positions the `hooks/list` stand-in does not report — one at a position that exists in `hooks.json` (as when another deck process wrote and trusted it after this run took its listing) and one at a position that does not — then run `dot-agent-deck hooks install --agent codex`. Only the record at the position missing from the file must be removed.
#[spec("codex/trust/007")]
#[test]
fn codex_trust_007_a_position_still_in_hooks_json_keeps_its_record() {
    let fixture = test_temp::tempdir().expect("create CLI fixture");
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
    write_fake_codex(fixture.path());
    let deck_command = expected_hook_command(
        seed_durable_binary(deck_home.path())
            .to_str()
            .expect("durable path is UTF-8"),
    );
    let user_rule = |n: u8| json!({"hooks": [{"type": "command", "command": format!("/usr/bin/env USER_HOOK={n}")}]});
    write_hooks(
        home.path(),
        &json!({"hooks": {"PreToolUse": [user_rule(1), user_rule(2), user_rule(3)]}}),
    );
    let key = |position: &str| format!("{}/hooks.json:{position}", home.path().display());
    let in_file = key("pre_tool_use:2:0");
    let gone = key("pre_tool_use:9:0");
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "[hooks.state.\"{in_file}\"]\ntrusted_hash = \"sha256:deck\"\n\n\
             [hooks.state.\"{gone}\"]\ntrusted_hash = \"sha256:deck\"\n"
        ),
    )
    .expect("seed Codex config");
    // The listing names the deck's hook (so the sweep runs) but not position
    // `2:0` — the shape a listing taken before a concurrent deck process
    // rewrote `hooks.json` has.
    let response = hook_list_response(vec![own_home_entry(&deck_command, 0, "sha256:deck")]);

    let output = run_cli_install(
        home.path(),
        deck_home.path(),
        &fixture_path(fixture.path()),
        &response,
    );
    assert!(
        output.status.success(),
        "hook install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let keys = trust_state_keys(home.path());
    assert!(
        keys.contains(&in_file),
        "a record at a position hooks.json still holds must survive even when the listing \
         missed it: {keys:?}"
    );
    assert!(
        !keys.contains(&gone),
        "a deck-hash record at a position neither listed nor in hooks.json must still go: \
         {keys:?}"
    );
}

/// Scenario: Launch the real wrapper in a deck pane against a Codex stand-in whose `app-server` takes 6 s to answer `initialize`, the shape a starved box gave real Codex 0.160.0. The deck's hook must still be trusted in the pinned home's `config.toml` before the stand-in is launched, so Codex would run it rather than stopping on its hook-review dialog.
#[spec("codex/trust/009")]
#[test]
fn codex_trust_009_a_slow_app_server_still_gets_the_spawn_trust_write() {
    let fixture = test_temp::tempdir().expect("create wrapper fixture");
    let home = test_temp::tempdir().expect("create Codex home");
    let deck_home = test_temp::tempdir().expect("create isolated deck HOME");
    let deck_command = expected_hook_command(
        seed_durable_binary(deck_home.path())
            .to_str()
            .expect("durable path is UTF-8"),
    );
    let fake_codex = write_fake_codex(fixture.path());
    let script = std::fs::read_to_string(&fake_codex).expect("read fake codex");
    let slow = script.replacen(
        "then\n    IFS= read -r _initialize\n",
        "then\n    IFS= read -r _initialize\n    sleep 6\n",
        1,
    );
    assert_ne!(
        slow, script,
        "the stand-in's app-server branch must gain the delay"
    );
    std::fs::write(&fake_codex, slow).expect("write slow fake codex");
    let key = "__CODEX_HOME__/hooks.json:pre_tool_use:0:0";
    let response = hook_list_response(vec![hook_entry(
        key,
        &deck_command,
        "__CODEX_HOME__/hooks.json",
        "sha256:deck",
        false,
    )]);

    let (output, args, _) = run_wrapped_program(
        std::path::Path::new("codex"),
        home.path(),
        fixture.path(),
        deck_home.path(),
        &response,
    );

    assert!(output.status.success(), "wrapper failed: {output:?}");
    assert!(!args.is_empty(), "the stand-in Codex was never launched");
    assert!(
        home.path().join("config.toml").is_file(),
        "a hooks/list reply 6 s late must still be waited for at spawn; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        trust_state_keys(home.path()),
        vec![key.replace("__CODEX_HOME__", &home.path().display().to_string())],
    );
}

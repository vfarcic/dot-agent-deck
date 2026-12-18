//! PRD #2662: the deck's Substrate settings model (`substrate.toml`), through
//! its pure API: editing the file's text, the defaults a client is shown, and
//! the values the daemon refuses.

use dot_agent_deck::substrate::cluster_deck::{Install, InstallSize};
use dot_agent_deck::substrate::settings::{
    self, SettingSource, SubstrateSettingEdit, SubstrateSettings, parse, parse_bytes,
    parse_cpu_millicores, resolve, validate_value, view,
};
use spec::spec;
use std::path::Path;

#[path = "../src/test_temp.rs"]
mod test_temp;

dot_agent_deck_test_harness::link!();

fn install() -> Install {
    Install {
        control_api: "api.ate-system.svc:443".into(),
        router: "atenet-router.ate-system.svc:8444".into(),
        atespace: "deck-1".into(),
        kubernetes_api: "https://kubernetes.default.svc".into(),
        agent_image: format!("r.example/agent@sha256:{}", "0".repeat(64)),
        default_size: InstallSize {
            cpu: "3".into(),
            memory: "6Gi".into(),
        },
    }
}

fn edit(text: &str, key: &str, value: &str) -> Result<String, String> {
    let dir = test_temp::tempdir().unwrap();
    let file = dir.path().join("substrate.toml");
    std::fs::write(&file, text).unwrap();
    settings::edit_at_checked(
        &file,
        &SubstrateSettingEdit {
            key: key.into(),
            value: value.into(),
        },
        |_, _| Ok(()),
    )?;
    Ok(std::fs::read_to_string(&file).unwrap())
}

/// Scenario: set every key of an empty settings file one after another, read
/// the file back, then clear one key and a `[size]` key; the text keeps a
/// comment and a key this build does not know, and the parsed settings hold exactly what was set.
#[spec("substrate/settings/001")]
#[test]
fn settings_001_round_trip_keeps_comments_and_unknown_keys() {
    let mut text = String::from("# mine\nfuture_key = \"kept\"\n");
    for (key, value) in [
        (
            "image",
            "registry.example.com/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455",
        ),
        ("anthropic_key_secret", "dad-secrets/anthropic/api-key"),
        // PRD #2662 MD1: Claude Code's sign-in, stored as said in lower case.
        ("claude_sign_in", "Subscription"),
        ("claude_token_secret", "dad-secrets/claude/token"),
        ("size.cpu", "500m"),
        ("size.memory", "8Gi"),
        // PRD #2662 M4: a top-level key set after the `[size]` table.
        ("sleep_after", "10m"),
        // PRD #2662 M5a: the other credentials and the network.
        ("openai_key_secret", "dad-secrets/openai/api-key"),
        ("git_token_secret", "dad-secrets/git"),
        ("git_hosts", "github.com,gitlab.example.com"),
        ("network.allow", "pypi.org,*.example.com"),
        ("network.defaults", "off"),
    ] {
        text = edit(&text, key, value).unwrap_or_else(|e| panic!("{key}: {e}"));
    }
    let parsed = parse(&text).expect("parses");
    assert_eq!(parsed.size.memory.as_deref(), Some("8Gi"));
    assert_eq!(parsed.sleep_after.as_deref(), Some("10m"));
    assert_eq!(parsed.get("claude_sign_in"), Some("subscription"));
    assert_eq!(
        parsed.get("claude_token_secret"),
        Some("dad-secrets/claude/token")
    );
    assert!(
        text.contains("# mine") && text.contains("future_key = \"kept\""),
        "{text}"
    );
    assert!(text.contains("[size]"), "{text}");
    for key in settings::KEYS {
        assert!(parsed.get(key).is_some(), "{key} round-trips");
    }

    let text = edit(&text, "git_hosts", "").unwrap();
    let text = edit(&text, "size.cpu", " ").unwrap();
    let parsed = parse(&text).unwrap();
    assert_eq!(parsed.git_hosts, None);
    assert_eq!(parsed.size.cpu, None);
    assert_eq!(parsed.size.memory.as_deref(), Some("8Gi"));

    // Clearing the last [size] key drops the empty table.
    let text = edit(&text, "size.memory", "").unwrap();
    assert!(!text.contains("[size]"), "{text}");
}

/// Scenario: show the settings of a deck with an empty file: where Substrate
/// is, the deck's atespace and its agent image are as the installation fixed
/// them, the size is the first default the installation chose, and nothing is
/// required. What an agent gets is read from the same two places: the
/// installation's image and size until a setting names others.
#[spec("substrate/settings/002")]
#[test]
fn settings_002_an_empty_file_shows_the_installation_and_the_defaults() {
    let empty = SubstrateSettings::default();
    let shown = view(
        &empty,
        Path::new("/cfg/substrate.toml"),
        &install(),
        Vec::new(),
    );
    assert_eq!(shown.file, "/cfg/substrate.toml");
    let sign_in = shown.entry("claude_sign_in").unwrap();
    assert_eq!(
        (sign_in.value.as_deref(), sign_in.source),
        (Some("api_key"), SettingSource::Default),
        "Claude Code signs in with the API key until a person chooses a subscription"
    );
    assert_eq!(
        shown.entry("claude_token_secret").unwrap().source,
        SettingSource::Unset
    );
    for (key, value) in [
        ("control_api", "api.ate-system.svc:443"),
        ("router", "atenet-router.ate-system.svc:8444"),
        ("atespace", "deck-1"),
        ("agent_image", install().agent_image.as_str()),
    ] {
        let entry = shown.entry(key).unwrap();
        assert_eq!(
            (entry.value.as_deref(), entry.source),
            (Some(value), SettingSource::Installed),
            "{key}"
        );
    }
    for (key, value) in [("size.cpu", "3"), ("size.memory", "6Gi")] {
        let entry = shown.entry(key).unwrap();
        assert_eq!(
            (entry.value.as_deref(), entry.source),
            (Some(value), SettingSource::Default),
            "{key}: the installation's first default size"
        );
    }
    let image = shown.entry("image").unwrap();
    assert_eq!(
        (image.value.as_deref(), image.source),
        (None, SettingSource::Unset)
    );
    assert_eq!(empty.refusal(), None, "nothing is required");

    let r = resolve(&empty, &install());
    assert_eq!(r.image, install().agent_image);
    assert_eq!((r.cpu_millicores, r.memory_bytes), (3000, 6 << 30));
    let mut set = SubstrateSettings::default();
    set.apply("size.cpu", "1.5").unwrap();
    let own = format!("registry.example.com/project@sha256:{}", "1".repeat(64));
    set.apply("image", &own).unwrap();
    let r = resolve(&set, &install());
    assert_eq!(r.atespace, "deck-1");
    assert_eq!(r.image, own, "a project's own image wins");
    assert_eq!(r.cpu_millicores, 1500);
    assert_eq!(r.memory_bytes, 6 << 30);
}

/// Scenario: try to set each key to values the daemon must refuse (an image
/// not pinned by digest, a zero, too large, exponent or more-than-three-
/// decimals CPU, a memory that is a fraction of a byte, has more than three
/// decimals or is too large, a size with no unit it knows, a key with no such setting, the installation's own among them) and
/// see each refused with a reason and nothing changed; the accepted forms,
/// an image pinned by digest among them, parse to Substrate's units, and a
/// settings file that is not valid is named as the thing to fix.
#[spec("substrate/settings/003")]
#[test]
fn settings_003_validation_refuses_with_a_reason() {
    for (key, value, why) in [
        ("image", "my image", "spaces"),
        (
            "image",
            "registry.example.com/agent:1",
            "not pinned by digest",
        ),
        ("image", "registry.example.com/agent:1", "crane digest"),
        (
            "image",
            "registry.example.com/agent",
            "docker buildx imagetools inspect",
        ),
        (
            "image",
            "registry.example.com/agent@sha256:abc",
            "64 lowercase hex",
        ),
        (
            "image",
            "registry.example.com/agent@sha256:6A1D6C1E0F4B2C7D8E9F00112233445566778899AABBCCDDEEFF001122334455",
            "64 lowercase hex",
        ),
        (
            "image",
            "registry.example.com/agent@md5:abc",
            "not a sha256 digest",
        ),
        (
            "image",
            "@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455",
            "not an image reference",
        ),
        ("size.cpu", "0", "more than zero"),
        ("size.cpu", "two", "CPU"),
        (
            "size.cpu",
            "9223372036854775.808",
            "too large: the deck counts CPU in millicores",
        ),
        ("size.cpu", "1e3", "not a CPU amount"),
        ("size.cpu", "0.0001", "more than three decimals"),
        ("size.memory", "0.1", "a fraction of a byte"),
        ("size.memory", "1.0625Gi", "more than three decimals"),
        (
            "size.memory",
            "8388608Ti",
            "too large: the deck counts memory in bytes",
        ),
        ("size.cpu", "-1", "more than zero"),
        ("size.memory", "4GB", "size"),
        ("size.memory", "0Gi", "usable"),
        ("colour", "blue", "unknown Substrate setting"),
        ("control_api", "api:443", "unknown Substrate setting"),
        ("claude_sign_in", "oauth", "takes api_key or subscription"),
        // MD1 fix round 3: a token the token check takes is refused as a
        // key; a short made-up one is not a reference either.
        (
            "claude_token_secret",
            "sk-ant-oat01-made-up-made-up-made-up-made-up-made-up-made-up-made-up-made-up-made-up-made-up",
            "never the key itself",
        ),
        (
            "claude_token_secret",
            "sk-ant-oat01-made-up",
            "namespace/secret/key",
        ),
        (
            "claude_token_secret",
            "claude/token",
            "namespace/secret/key",
        ),
    ] {
        let mut s = SubstrateSettings::default();
        let refused = s
            .apply(key, value)
            .expect_err(&format!("{key}={value:?} is refused"));
        assert!(refused.contains(why), "{key}={value:?}: {refused}");
        assert_eq!(s, SubstrateSettings::default(), "nothing changed for {key}");
        assert!(edit("", key, value).is_err());
    }
    assert_eq!(parse_cpu_millicores("2"), Ok(2000));
    assert_eq!(parse_cpu_millicores("250m"), Ok(250));
    assert_eq!(parse_bytes("512Mi"), Ok(512 << 20));
    assert_eq!(parse_bytes("1G"), Ok(1_000_000_000));
    assert_eq!(parse_bytes("1024"), Ok(1024));

    // A hand-edited bad value is reported, not trusted.
    let hand = parse("image = \"agent:1\"\n[size]\ncpu = \"lots\"\n").unwrap();
    let problems = hand.problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].starts_with("image:") && problems[1].starts_with("size.cpu:"));
    let r = resolve(&hand, &install());
    assert_eq!(
        (r.image, r.cpu_millicores),
        (install().agent_image, 3000),
        "the installation's image and size stand in for the values not valid"
    );
    // A file that is not TOML is refused by an edit rather than replaced.
    assert!(edit("this is = = not toml", "image", "x").is_err());
    // An image pinned by digest is accepted, with or without a tag.
    for ok in [
        "registry.example.com/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455",
        "localhost:5001/agent:e2e@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455",
    ] {
        assert!(validate_value("image", ok).is_ok(), "{ok}");
    }

    // Through the file: a value refused is the value's reason; a file that
    // cannot be edited is named, to be fixed by hand.
    let dir = test_temp::tempdir().unwrap();
    let path = dir.path().join("substrate.toml");
    let refused = settings::edit_at_checked(
        &path,
        &SubstrateSettingEdit {
            key: "size.memory".into(),
            value: "lots".into(),
        },
        |_, _| Ok(()),
    )
    .unwrap_err();
    // MD1 fix round 3: the reason, never the value.
    assert!(refused.starts_with("it is not a size"), "{refused}");
    assert!(!refused.contains("lots"), "{refused}");
    std::fs::write(&path, "size = \"not a table\"\n").unwrap();
    let broken = settings::edit_at_checked(
        &path,
        &SubstrateSettingEdit {
            key: "image".into(),
            value: "img@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455"
                .into(),
        },
        |_, _| Ok(()),
    )
    .unwrap_err();
    assert!(broken.contains("fix it by hand first"), "{broken}");
}

fn install_sized(cpu: &str, memory: &str) -> Install {
    let mut install = install();
    install.default_size = InstallSize {
        cpu: cpu.into(),
        memory: memory.into(),
    };
    install
}

/// Scenario: start a cluster deck installed with 2 CPU and 8Gi on an empty settings file, then restart it after the chart moved to 4 CPU and 16Gi. The first start saves 2 and 8Gi as the deck's own size, shown as set; the restart keeps them, so agents still get 2 CPU and 8Gi; a size a person set is kept the same way, and clearing the deck's size is refused with a reason while its value stays.
#[spec("substrate/settings/005")]
#[test]
fn settings_005_the_installations_size_is_saved_at_the_first_start_and_kept() {
    let dir = test_temp::tempdir().unwrap();
    let file = dir.path().join("substrate.toml");

    settings::seed_default_size(&file, &install_sized("2", "8Gi")).unwrap();
    let saved = settings::load_from(&file).unwrap();
    assert_eq!(saved.get("size.cpu"), Some("2"));
    assert_eq!(saved.get("size.memory"), Some("8Gi"));

    let moved = install_sized("4", "16Gi");
    settings::seed_default_size(&file, &moved).unwrap();
    let saved = settings::load_from(&file).unwrap();
    let r = resolve(&saved, &moved);
    assert_eq!(
        (r.cpu_millicores, r.memory_bytes),
        (2000, 8 << 30),
        "a chart change after the first start does not change the deck's size"
    );
    let shown = view(&saved, &file, &moved, Vec::new());
    for (key, value) in [("size.cpu", "2"), ("size.memory", "8Gi")] {
        let entry = shown.entry(key).unwrap();
        assert_eq!(
            (entry.value.as_deref(), entry.source),
            (Some(value), SettingSource::Set),
            "{key}"
        );
    }

    let own = SubstrateSettingEdit {
        key: "size.memory".into(),
        value: "12Gi".into(),
    };
    settings::edit_at_checked(&file, &own, |_, _| Ok(())).unwrap();
    settings::seed_default_size(&file, &moved).unwrap();
    assert_eq!(
        settings::load_from(&file).unwrap().get("size.memory"),
        Some("12Gi")
    );

    for key in ["size.cpu", "size.memory"] {
        let clear = SubstrateSettingEdit {
            key: key.into(),
            value: "  ".into(),
        };
        let why = settings::cluster_deck_edit_refusal(&clear)
            .unwrap_or_else(|| panic!("clearing {key} is refused"));
        assert!(why.contains(key) && why.contains("new value"), "{why}");
    }
    let other = SubstrateSettingEdit {
        key: "image".into(),
        value: String::new(),
    };
    assert_eq!(settings::cluster_deck_edit_refusal(&other), None);
}

/// Scenario: give CPU and memory amounts of 30 and 40 nines, and 1 followed by 29 zeros, with every unit and with three decimals: each is more than the deck can count, and for some the arithmetic overflows on the way. Each is refused as too large to count, with no panic and never accepted.
#[spec("substrate/settings/007")]
#[test]
fn settings_007_an_amount_the_deck_cannot_count_is_refused_as_too_large() {
    let thirty = "9".repeat(30);
    let forty = "9".repeat(40);
    let mut cases = Vec::new();
    for whole in [&thirty, &forty, &format!("1{}", "0".repeat(29))] {
        for decimals in ["", ".999"] {
            for unit in ["", "Ki", "K", "k", "Mi", "M", "Gi", "G", "Ti", "T"] {
                if !(unit.is_empty() && !decimals.is_empty()) {
                    cases.push(("size.memory", format!("{whole}{decimals}{unit}")));
                }
            }
            cases.push(("size.cpu", format!("{whole}{decimals}")));
        }
        cases.push(("size.cpu", format!("{whole}m")));
    }
    for (key, value) in cases {
        let why = validate_value(key, &value).unwrap_err();
        assert!(
            why.contains("too large: the deck counts"),
            "{key}={value}: {why}"
        );
    }
}

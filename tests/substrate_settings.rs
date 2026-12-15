//! PRD #2662: the deck's Substrate settings model (`substrate.toml`), through
//! its pure API: editing the file's text, the defaults a client is shown, and
//! the values the daemon refuses.

use dot_agent_deck::substrate::settings::{
    self, SettingSource, SubstrateSettingEdit, SubstrateSettings, apply_edit_to_text,
    default_atespace, parse, parse_bytes, parse_cpu_millicores, resolve, validate_value, view,
};
use spec::spec;
use std::path::Path;

#[path = "../src/test_temp.rs"]
mod test_temp;

dot_agent_deck_test_harness::link!();

fn edit(text: &str, key: &str, value: &str) -> Result<String, String> {
    apply_edit_to_text(
        text,
        &SubstrateSettingEdit {
            key: key.into(),
            value: value.into(),
        },
    )
}

/// Scenario: set every key of an empty settings file one after another, read
/// the file back, then clear one key and a `[size]` key; the text keeps a
/// comment and a key this build does not know, and the parsed settings hold exactly what was set, including the default placement for new agents.
#[spec("substrate/settings/001")]
#[test]
fn settings_001_round_trip_keeps_comments_and_unknown_keys() {
    let mut text = String::from("# mine\nfuture_key = \"kept\"\n");
    for (key, value) in [
        ("control_api", "172.18.0.2:30443"),
        ("router", "[fd00::2]:30844"),
        ("kubeconfig", "~/.kube/config"),
        ("context", "kind-dad"),
        (
            "token_file",
            if cfg!(windows) {
                r"C:\etc\deck\token"
            } else {
                "/etc/deck/token"
            },
        ),
        ("atespace", "team-a"),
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
        ("size.disk", "40Gi"),
        // PRD #2662 M4: a top-level key set after the `[size]` table.
        ("sleep_after", "10m"),
        // PRD #2662 M5a: the other credentials and the network.
        ("openai_key_secret", "dad-secrets/openai/api-key"),
        ("git_token_secret", "dad-secrets/git"),
        ("git_hosts", "github.com,gitlab.example.com"),
        ("network.allow", "pypi.org,*.example.com"),
        ("network.defaults", "off"),
        // PRD #2662 M5b: the `[checkout]` table.
        ("checkout.max_bundle", "1Gi"),
        ("checkout.import_memory", "4Gi"),
        ("default_runs_in", "substrate"),
    ] {
        text = edit(&text, key, value).unwrap_or_else(|e| panic!("{key}: {e}"));
    }
    let parsed = parse(&text).expect("parses");
    assert_eq!(parsed.control_api.as_deref(), Some("172.18.0.2:30443"));
    assert_eq!(parsed.router.as_deref(), Some("[fd00::2]:30844"));
    assert_eq!(parsed.size.memory.as_deref(), Some("8Gi"));
    assert_eq!(parsed.sleep_after.as_deref(), Some("10m"));
    assert_eq!(parsed.get("default_runs_in"), Some("substrate"));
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
    assert!(text.contains("[checkout]"), "{text}");
    for key in settings::KEYS {
        assert!(parsed.get(key).is_some(), "{key} round-trips");
    }

    let text = edit(&text, "context", "").unwrap();
    let text = edit(&text, "size.cpu", " ").unwrap();
    let parsed = parse(&text).unwrap();
    assert_eq!(parsed.context, None);
    assert_eq!(parsed.size.cpu, None);
    assert_eq!(parsed.size.memory.as_deref(), Some("8Gi"));

    // Clearing the last [size] key drops the empty table.
    let text = edit(&text, "size.memory", "").unwrap();
    let text = edit(&text, "size.disk", "").unwrap();
    assert!(!text.contains("[size]"), "{text}");
}

/// Scenario: show the settings of a deck with an empty file: the atespace is
/// the deck's own (named from its id), the size has the deck's defaults, the
/// kubeconfig is decided when connecting, and the required control API,
/// router and image are reported missing, and new agents default to this machine.
#[spec("substrate/settings/002")]
#[test]
fn settings_002_defaults_name_the_atespace_from_the_deck() {
    assert_eq!(default_atespace("abcdefgh"), "dot-agent-deck-abcdefgh");
    assert!(validate_value("atespace", &default_atespace("a2b3c4d5")).is_ok());

    let empty = SubstrateSettings::default();
    let shown = view(
        &empty,
        Path::new("/cfg/substrate.toml"),
        "abcdefgh",
        Vec::new(),
    );
    assert_eq!(shown.file, "/cfg/substrate.toml");
    assert_eq!(
        shown
            .entry("default_runs_in")
            .and_then(|e| e.value.as_deref()),
        Some("local"),
        "new agents default to this machine until a person chooses otherwise"
    );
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
    let atespace = shown.entry("atespace").unwrap();
    assert_eq!(atespace.value.as_deref(), Some("dot-agent-deck-abcdefgh"));
    assert_eq!(atespace.source, SettingSource::Default);
    assert_eq!(shown.entry("size.cpu").unwrap().value.as_deref(), Some("2"));
    assert_eq!(
        shown.entry("size.memory").unwrap().value.as_deref(),
        Some("4Gi")
    );
    assert_eq!(
        shown.entry("size.disk").unwrap().value.as_deref(),
        Some("20Gi")
    );
    assert_eq!(
        shown
            .entry("checkout.max_bundle")
            .and_then(|e| e.value.as_deref()),
        Some("256Mi")
    );
    let kubeconfig = shown.entry("kubeconfig").unwrap();
    assert_eq!(
        (kubeconfig.source, kubeconfig.value.clone()),
        (SettingSource::Default, None)
    );
    for key in ["control_api", "router", "image"] {
        let e = shown.entry(key).unwrap();
        assert!(
            e.required && e.source == SettingSource::Unset,
            "{key}: {e:?}"
        );
    }
    assert_eq!(
        empty.missing_required(),
        vec!["control_api", "router", "image"]
    );

    // A set atespace wins; `~/` is expanded against the daemon's home.
    let mut set = SubstrateSettings::default();
    set.apply("atespace", "team-a").unwrap();
    set.apply("kubeconfig", "~/k/config").unwrap();
    set.apply("size.cpu", "1.5").unwrap();
    let r = resolve(&set, "abcdefgh", Some(Path::new("/home/me")));
    assert_eq!(r.atespace, "team-a");
    assert_eq!(
        r.kubeconfig.as_deref(),
        Some(Path::new("/home/me/k/config"))
    );
    assert_eq!(r.cpu_millicores, 1500);
    assert_eq!(r.memory_bytes, 4 << 30);
    assert_eq!(
        view(&set, Path::new("/x"), "abcdefgh", Vec::new())
            .entry("atespace")
            .unwrap()
            .source,
        SettingSource::Set
    );
}

/// Scenario: try to set each key to values the daemon must refuse (a scheme
/// on an address, a missing port, an unbracketed IPv6 address or a host with
/// extra colons, userinfo or a query, a relative path, a pasted kubeconfig
/// with line breaks, an uppercase atespace, an image not pinned by digest, a
/// zero or overflowing CPU, a size with no unit it knows, an unknown key) and
/// see each refused with a reason and nothing changed; the accepted forms,
/// an image pinned by digest among them, parse to Substrate's units, and a
/// settings file that is not valid is named as the thing to fix, including an unknown default placement.
#[spec("substrate/settings/003")]
#[test]
fn settings_003_validation_refuses_with_a_reason() {
    for (key, value, why) in [
        ("control_api", "https://api:443", "scheme"),
        ("control_api", "api.example.com", "host:port"),
        ("router", "host:0", "port"),
        ("router", "[fd00::2:30844", "closing ]"),
        ("router", "::1:30844", "host"),
        ("router", "a:b:443", "host"),
        ("control_api", "user:pass@host:443", "host"),
        ("control_api", "host?x:443", "host"),
        ("control_api", "host#x:443", "host"),
        ("control_api", "ho st:443", "host"),
        ("kubeconfig", "relative/config", "absolute"),
        ("kubeconfig", "apiVersion: v1\nkind: Config", "line break"),
        ("token_file", "token.txt", "absolute"),
        ("atespace", "Team-A", "lowercase"),
        ("atespace", "-team", "starts and ends"),
        ("atespace", &"a".repeat(64), "63"),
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
        ("size.cpu", "1e300", "more CPU than"),
        ("size.cpu", "-1", "more than zero"),
        ("size.memory", "4GB", "size"),
        ("size.disk", "0Gi", "usable"),
        ("checkout.max_bundle", "big", "size"),
        ("colour", "blue", "unknown Substrate setting"),
        ("default_runs_in", "moon", "local"),
        ("claude_sign_in", "oauth", "takes api_key or subscription"),
        // MD1 fix round 3: a token as long as a real one is refused as a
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
    let hand = parse("control_api = \"https://x:1\"\n[size]\ncpu = \"lots\"\n").unwrap();
    let problems = hand.problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].starts_with("control_api:") && problems[1].starts_with("size.cpu:"));
    let r = resolve(&hand, "abcdefgh", None);
    assert_eq!((r.control_api, r.cpu_millicores), (None, 2000));
    // A file that is not TOML is refused by an edit rather than replaced.
    assert!(edit("this is = = not toml", "image", "x").is_err());
    // An image pinned by digest is accepted, with or without a tag.
    for ok in [
        "registry.example.com/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455",
        "localhost:5001/agent:e2e@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455",
    ] {
        assert!(validate_value("image", ok).is_ok(), "{ok}");
    }
    // The accepted address forms.
    for ok in ["172.18.0.2:30443", "[fd00::2]:30844", "api.example.com:443"] {
        assert!(validate_value("control_api", ok).is_ok(), "{ok}");
    }

    // Through the file: a value refused is the value's reason; a file that
    // cannot be edited is named, to be fixed by hand.
    let dir = test_temp::tempdir().unwrap();
    let path = dir.path().join("substrate.toml");
    let refused = settings::edit_at(
        &path,
        &SubstrateSettingEdit {
            key: "size.memory".into(),
            value: "lots".into(),
        },
    )
    .unwrap_err();
    // MD1 fix round 3: the reason, never the value.
    assert!(refused.starts_with("it is not a size"), "{refused}");
    assert!(!refused.contains("lots"), "{refused}");
    std::fs::write(&path, "size = \"not a table\"\n").unwrap();
    let broken = settings::edit_at(
        &path,
        &SubstrateSettingEdit {
            key: "image".into(),
            value: "img@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455"
                .into(),
        },
    )
    .unwrap_err();
    assert!(broken.contains("fix it by hand first"), "{broken}");
}

/// Scenario: a `~/` path, and on Windows a `~\` one too, is accepted and
/// expanded against the daemon's home; an absolute path of the platform's own
/// form is accepted.
#[test]
fn settings_home_relative_paths_expand_on_every_platform() {
    let mut set = SubstrateSettings::default();
    set.apply("kubeconfig", "~/k/config").unwrap();
    let home = Path::new("/home/me");
    assert_eq!(
        resolve(&set, "d", Some(home)).kubeconfig.as_deref(),
        Some(home.join("k/config").as_path())
    );
    if cfg!(windows) {
        set.apply("token_file", r"~\deck\token").unwrap();
        assert_eq!(
            resolve(&set, "d", Some(home)).token_file.as_deref(),
            Some(home.join(r"deck\token").as_path())
        );
        assert!(validate_value("token_file", r"C:\deck\token").is_ok());
    } else {
        assert!(validate_value("token_file", r"~\deck\token").is_err());
        assert!(validate_value("token_file", "/deck/token").is_ok());
    }
}

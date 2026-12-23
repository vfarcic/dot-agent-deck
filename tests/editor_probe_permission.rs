//! `inbox/doorbell/053`: the composer probe's permission to arm, from the
//! agent's `editor_probe` facts, and the e2e assumption that stands in for
//! them on a named release (`src/composer_probe/mod.rs`,
//! `src/doorbell_activation.rs`).
#[cfg(all(not(feature = "e2e"), target_os = "linux"))]
dot_agent_deck_test_harness::link!();
#[cfg(all(not(feature = "e2e"), target_os = "linux"))]
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[cfg(all(not(feature = "e2e"), target_os = "linux"))]
#[path = "support/editor_installation.rs"]
mod installation;

use dot_agent_deck::composer_probe::{Binding, InertCause, Permission, permission};
use dot_agent_deck::doorbell_activation::{
    AGENT_FACTS, AgentFacts, CLAUDE_FACTS, CODEX_FACTS, EditorProbe, EditorSelection, ExportShape,
    KeymapSource, LatchedRelease, Measurement, PasteToggles, RECORDED_RELEASES,
    assumed_editor_probes, parse_assumed_editor_probes,
};
use dot_agent_deck::event::AgentType;
use semver::Version;
use spec::spec;

const CODEX: AgentType = AgentType::Codex;
const CLAUDE: AgentType = AgentType::ClaudeCode;

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

const PROBE: EditorProbe<'static> = EditorProbe {
    export: ExportShape::ClaudeTmpdir,
    selection: EditorSelection::ClaudeCode,
    paste_toggles: PasteToggles {
        disables: 1,
        enables: 1,
    },
    keymap_sources: &[KeymapSource::ClaudeKeybindings],
    keymap_loaded_at_start: Measurement::Verified(()),
    inert_candidates: &[],
    pasted_bel_is_text: Measurement::Absent,
};

/// The shipped facts with Claude Code's editor probe set to `PROBE`.
fn claude_verified() -> Vec<AgentFacts<'static>> {
    vec![
        AgentFacts {
            editor_probe: Measurement::Verified(PROBE),
            ..CLAUDE_FACTS
        },
        CODEX_FACTS,
    ]
}

/// Scenario: Ask for the permission to arm on Claude Code generations whose header has not arrived, latched nothing, latched two releases or had its scanner dropped, or latched a release (one recorded, a patch past it, an older one, a number from another agent's range), with Claude Code's editor-probe fact verified and in every other state, each while the agent root is still being looked for, bound, or never to be bound; and on agents with no facts or no verified editor probe. Any latched release with the fact verified and the root bound is armable; a header that latched nothing, a fact not verified, an agent with no facts, or a root never bound settles the generation as inert at once, and anything else waits.
#[spec("inbox/doorbell/053")]
#[test]
fn doorbell_053_permission_needs_the_header_a_verified_record_and_the_root() {
    use Binding::{Bound, Never, Waiting};
    use InertCause::{NoEditorRecord, Unbound, UnknownRelease, UnsupportedAgent};
    use Permission::{Armable, Inert, Pending};
    let records = claude_verified();
    let known = |r: &str| Some(LatchedRelease::Known(v(r)));
    let cases: Vec<(&str, Option<LatchedRelease>, [Permission; 3])> = vec![
        ("no header yet", None, [Pending, Pending, Inert(Unbound)]),
        (
            "unseen",
            Some(LatchedRelease::Unseen),
            [Inert(UnknownRelease); 3],
        ),
        (
            "conflict",
            Some(LatchedRelease::Conflict),
            [Inert(UnknownRelease); 3],
        ),
        (
            "geometry",
            Some(LatchedRelease::ScannerGeometry),
            [Inert(UnknownRelease); 3],
        ),
        (
            "budget",
            Some(LatchedRelease::ScannerBudget),
            [Inert(UnknownRelease); 3],
        ),
        (
            "a recorded release",
            known("2.1.310"),
            [Pending, Armable, Inert(Unbound)],
        ),
        (
            "a patch past it",
            known("2.1.311"),
            [Pending, Armable, Inert(Unbound)],
        ),
        (
            "older",
            known("2.1.300"),
            [Pending, Armable, Inert(Unbound)],
        ),
        (
            "Codex's release number",
            known("0.164.0"),
            [Pending, Armable, Inert(Unbound)],
        ),
    ];
    for (name, header, want) in &cases {
        for (binding, want) in [Waiting, Bound, Never].into_iter().zip(want) {
            assert_eq!(
                permission(&records, &[], &CLAUDE, header.as_ref(), binding),
                *want,
                "{name}, {binding:?}"
            );
        }
    }
    // Facts without a verified editor probe, in every state but verified.
    for editor in [
        Measurement::Absent,
        Measurement::Unverified,
        Measurement::Failed,
    ] {
        let records: Vec<_> = records
            .iter()
            .map(|r| AgentFacts {
                editor_probe: editor,
                ..r.clone()
            })
            .collect();
        for binding in [Waiting, Bound, Never] {
            for release in ["2.1.310", "2.1.311"] {
                assert_eq!(
                    permission(&records, &[], &CLAUDE, known(release).as_ref(), binding),
                    Inert(NoEditorRecord),
                    "{editor:?} {binding:?} {release}"
                );
            }
        }
    }
    // The probe must be the generation's own agent's: with Claude Code's
    // verified and Codex's taken away, a Codex generation has none.
    let codex_without: Vec<_> = records
        .iter()
        .map(|r| AgentFacts {
            editor_probe: if r.agent == CODEX {
                Measurement::Absent
            } else {
                r.editor_probe
            },
            ..r.clone()
        })
        .collect();
    assert_eq!(
        permission(
            &codex_without,
            &[],
            &CODEX,
            known("2.1.310").as_ref(),
            Bound
        ),
        Inert(NoEditorRecord)
    );
    // An agent with no facts.
    for agent in [AgentType::OpenCode, AgentType::Pi, AgentType::Devin] {
        assert_eq!(
            permission(&records, &[], &agent, known("2.1.310").as_ref(), Bound),
            Inert(UnsupportedAgent),
            "{agent:?}"
        );
    }
    // Incomplete ring facts decide nothing here: the editor probe does.
    let incomplete: Vec<_> = records
        .iter()
        .map(|r| AgentFacts {
            echo: Measurement::Unverified,
            head_echo: Measurement::Absent,
            ..r.clone()
        })
        .collect();
    assert_eq!(
        permission(&incomplete, &[], &CLAUDE, known("2.1.310").as_ref(), Bound),
        Armable
    );
}

/// Scenario: Ask for the permission to arm on every recorded release and on releases nobody measured, pre-releases among them, with the facts as shipped and with no e2e assumption read. Every Claude Code release, whose editor probe the Claude activation verified, and every Codex release, whose editor probe the Codex activation verified (0.160.0, never measured, among them), can arm: each waits while its root is looked for, is armable once the root is bound, and is inert when it is never bound.
#[spec("inbox/doorbell/053")]
#[test]
fn doorbell_053_only_the_activated_release_is_armable() {
    assert!(assumed_editor_probes().is_empty());
    let releases: Vec<(AgentType, Version)> = RECORDED_RELEASES
        .iter()
        .map(|r| (r.measured.agent.clone(), r.release.clone()))
        .chain([
            (CLAUDE, v("2.1.320")),
            (CODEX, v("0.170.0")),
            (CLAUDE, v("2.1.330-beta.1")),
            (CODEX, v("0.172.0-alpha.2")),
        ])
        .collect();
    for (agent, release) in &releases {
        let header = LatchedRelease::Known(release.clone());
        let activated = *agent == CLAUDE || *agent == CODEX;
        for binding in [Binding::Waiting, Binding::Bound, Binding::Never] {
            let expected = match (activated, &binding) {
                (false, _) => Permission::Inert(InertCause::NoEditorRecord),
                (true, Binding::Waiting) => Permission::Pending,
                (true, Binding::Bound) => Permission::Armable,
                (true, Binding::Never) => Permission::Inert(InertCause::Unbound),
            };
            assert_eq!(
                permission(&AGENT_FACTS, &[], agent, Some(&header), binding),
                expected,
                "{agent:?} {release}"
            );
        }
    }
}

/// Scenario: Run this test again in separate subprocesses of a build without the e2e feature, with valid and malformed editor-probe assumption variables set. The production reader ignores both values: every Claude Code and every Codex release can arm on its agent's verified editor-probe fact. On Linux, the actual production daemon also starts synthetic commands: a direct Claude Code gets the installation the Claude activation rolled out (the deck's helper as its editor and a tool environment file), a direct Codex the one the Codex activation rolled out (the helper as its editor, no environment file, and its shell tool's editor settings as arguments after its own for the set values), every other command keeps its original editor environment and its complete argv, whatever the variable names.
#[spec("inbox/probe/012")]
#[test]
#[cfg(not(feature = "e2e"))]
fn probe_012_production_reader_ignores_set_editor_assumption() {
    const ASSUME: &str = "DOT_AGENT_DECK_E2E_ASSUME_EDITOR_PROBE";
    const CHILD: &str = "DOT_AGENT_DECK_PRODUCTION_READER_CHILD";
    if let Some(expected) = std::env::var_os(CHILD) {
        assert_eq!(std::env::var_os(ASSUME), Some(expected));
        assert!(
            assumed_editor_probes().is_empty(),
            "a set e2e variable must not supply production editor records"
        );
        for recorded in &RECORDED_RELEASES {
            let agent = &recorded.measured.agent;
            let header = LatchedRelease::Known(recorded.release.clone());
            let expected = Permission::Armable;
            assert_eq!(
                permission(
                    &AGENT_FACTS,
                    &assumed_editor_probes(),
                    agent,
                    Some(&header),
                    Binding::Bound
                ),
                expected,
                "{agent:?} {}: the production build's own facts decide, not the variable",
                recorded.release
            );
        }
        #[cfg(target_os = "linux")]
        if let Some(features) = deck_under_test_features()
            && features.iter().any(|feature| feature == "e2e")
        {
            // Cargo keeps one `target/debug/dot-agent-deck` for every feature
            // set, so a `--features e2e` build in the same checkout (a
            // `cargo test-e2e`, a docs-screenshots run) that finishes before
            // the harness freezes its copy leaves an e2e deck where the
            // production one was. That deck honours the assumption by design,
            // so what it does says nothing about the production daemon this
            // half checks. The features are the frozen copy's, the binary the
            // daemon below would run (review R13). The skip is said with
            // `SKIP:` so gate evidence can tell this half did not run: the
            // test still passes, so a pass is not evidence the half ran.
            println!(
                "SKIP: probe_012's production daemon half is UNVERIFIED: the deck under test {} \
                 was built with features {features:?} by a concurrent build in this checkout; \
                 rerun once no `--features e2e` build is running",
                common::contained_deck_binary().display()
            );
            eprintln!(
                "SKIP: probe_012's production daemon half is UNVERIFIED (deck built with {features:?})"
            );
            return;
        }
        #[cfg(target_os = "linux")]
        {
            use serde_json::{Value, json};
            let value = std::env::var(ASSUME).unwrap();
            let daemon = common::spawn_daemon_serve_with_env(None, "0", &[(ASSUME, &value)]);
            for kind in ["claude", "codex", "opencode", "pi", "wrapper"] {
                for (state, original) in [
                    ("unset", None),
                    ("empty", Some("")),
                    ("set", Some("user-editor --literal")),
                ] {
                    let name = format!("production-{kind}-{state}");
                    let release = if kind == "codex" {
                        "0.164.0"
                    } else {
                        "2.1.310"
                    };
                    let spawned =
                        installation::spawn(&daemon, &name, kind, release, original, None, false);
                    if kind == "claude" || kind == "codex" {
                        // The activations' rollout, not the variable.
                        let helper = installation::installed(&spawned);
                        for variable in ["VISUAL", "EDITOR"] {
                            assert_eq!(
                                spawned.report["env"][variable],
                                json!(helper.display().to_string()),
                                "{name}: {variable}"
                            );
                        }
                        let mut argv = spawned.original_argv.as_array().unwrap().clone();
                        if kind == "claude" {
                            assert!(
                                spawned.report["env"]["CLAUDE_ENV_FILE"].is_string(),
                                "{name}"
                            );
                        } else {
                            assert_eq!(
                                spawned.report["env"]["CLAUDE_ENV_FILE"],
                                Value::Null,
                                "{name}"
                            );
                            if let Some(value) = original {
                                for variable in ["VISUAL", "EDITOR"] {
                                    argv.push(json!("-c"));
                                    argv.push(json!(format!(
                                        "shell_environment_policy.set.{variable}=\"{value}\""
                                    )));
                                }
                            }
                        }
                        assert_eq!(spawned.report["argv"], Value::Array(argv), "{name}");
                        continue;
                    } else {
                        assert_eq!(spawned.report["env"]["VISUAL"], json!(original), "{name}");
                        assert_eq!(spawned.report["env"]["EDITOR"], json!(original), "{name}");
                        assert_eq!(
                            spawned.report["env"]["CLAUDE_ENV_FILE"],
                            Value::Null,
                            "{name}"
                        );
                    }
                    assert_eq!(spawned.report["argv"], spawned.original_argv, "{name}");
                }
            }
        }
        return;
    }
    for value in ["claude@2.1.310", "codex@0.164.0", "broken"] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "probe_012_production_reader_ignores_set_editor_assumption",
                "--nocapture",
            ])
            .env(ASSUME, value)
            .env(CHILD, value)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "production reader with {value:?}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The cargo features of the deck binary this process actually runs: the
/// harness's frozen, contained copy ([`common::contained_deck_binary`]), not
/// the mutable `target/<profile>/dot-agent-deck` a concurrent build may
/// replace (PRD #1790 review R13). Cargo's records give them: the build in
/// `deps/` that the contained copy is a hard link to (the same inode), or,
/// where the harness had to copy it to another filesystem, the one build in
/// `deps/` with the same bytes; then that build's fingerprint. `None` when
/// the records do not say, so the caller goes on as without the check.
#[cfg(all(not(feature = "e2e"), target_os = "linux"))]
fn deck_under_test_features() -> Option<Vec<String>> {
    let built = std::path::Path::new(common::deck_binary_path());
    recorded_features(built.parent()?, common::contained_deck_binary())
}

/// The file cargo records a build of the `dot-agent-deck` binary in.
#[cfg(all(not(feature = "e2e"), target_os = "linux"))]
const DECK_RECORD: &str = "bin-dot-agent-deck.json";

/// [`deck_under_test_features`] with cargo's profile directory and the deck
/// given.
///
/// The builds come from `.fingerprint/`, one directory per build, and are then
/// opened in `deps/` by name. `deps/` is not listed: in a long-lived checkout it
/// held 2.1 million files, nearly all split debug files (`.dwo`), and one
/// listing took 27 seconds in a `cargo test-fast` while other builds used the
/// disk. The test makes this check three times, and has run into its 180 second
/// limit.
#[cfg(all(not(feature = "e2e"), target_os = "linux"))]
fn recorded_features(
    profile: &std::path::Path,
    contained: &std::path::Path,
) -> Option<Vec<String>> {
    use std::os::unix::fs::MetadataExt;
    let frozen = contained.metadata().ok()?;
    let deps = profile.join("deps");
    let candidates: Vec<(String, std::fs::Metadata, std::path::PathBuf)> =
        std::fs::read_dir(profile.join(".fingerprint"))
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let hash = name.strip_prefix("dot-agent-deck-")?;
                // Only a build of the deck itself has this record.
                let record = entry.path().join(DECK_RECORD);
                record.is_file().then(|| hash.to_string())
            })
            .filter_map(|hash| {
                let path = deps.join(format!("dot_agent_deck-{hash}"));
                Some((hash, path.metadata().ok()?, path))
            })
            .collect();
    let same_bytes = |path: &std::path::Path| {
        let read = |p: &std::path::Path| std::fs::read(p).ok();
        read(path).is_some_and(|theirs| read(contained).is_some_and(|ours| ours == theirs))
    };
    let hash = candidates
        .iter()
        .find(|(_, meta, _)| meta.dev() == frozen.dev() && meta.ino() == frozen.ino())
        .or_else(|| {
            let mut same = candidates
                .iter()
                .filter(|(_, meta, path)| meta.len() == frozen.len() && same_bytes(path));
            match (same.next(), same.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        })
        .map(|(hash, _, _)| hash.clone())?;
    let fingerprint = profile
        .join(".fingerprint")
        .join(format!("dot-agent-deck-{hash}"))
        .join(DECK_RECORD);
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fingerprint).ok()?).ok()?;
    serde_json::from_str(record["features"].as_str()?).ok()
}

/// The check `inbox/probe/012` makes of the deck it runs reads cargo's records
/// and the builds they name, never the list of `deps/`, which can hold millions
/// of files. So it works here with a `deps/` nobody may list, for a deck that is
/// a hard link of its build and for one that is a copy.
#[test]
#[cfg(all(not(feature = "e2e"), target_os = "linux"))]
fn the_deck_under_test_is_identified_without_listing_every_build_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::harness_tempdir().unwrap();
    let profile = dir.path();
    let deps = profile.join("deps");
    std::fs::create_dir(&deps).unwrap();
    for (hash, bytes, features) in [
        ("aaaa", "plain deck", r#"["default"]"#),
        ("bbbb", "e2e deck..", r#"["default","e2e"]"#),
    ] {
        std::fs::write(deps.join(format!("dot_agent_deck-{hash}")), bytes).unwrap();
        let record = profile.join(format!(".fingerprint/dot-agent-deck-{hash}"));
        std::fs::create_dir_all(&record).unwrap();
        let json = serde_json::json!({ "features": features });
        std::fs::write(record.join("bin-dot-agent-deck.json"), json.to_string()).unwrap();
    }
    // Another target of the package: a directory without the deck's record.
    std::fs::create_dir(profile.join(".fingerprint/dot-agent-deck-cccc")).unwrap();
    let linked = profile.join("linked");
    std::fs::hard_link(deps.join("dot_agent_deck-bbbb"), &linked).unwrap();
    let copied = profile.join("copied");
    std::fs::copy(deps.join("dot_agent_deck-aaaa"), &copied).unwrap();
    let unknown = profile.join("unknown");
    std::fs::write(&unknown, "other deck").unwrap();
    // Files in it can be opened by name; the directory cannot be listed.
    std::fs::set_permissions(&deps, std::fs::Permissions::from_mode(0o300)).unwrap();
    let found = [&linked, &copied, &unknown].map(|deck| recorded_features(profile, deck));
    std::fs::set_permissions(&deps, std::fs::Permissions::from_mode(0o700)).unwrap();
    let list = |names: &[&str]| Some(names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
    assert_eq!(
        found,
        [list(&["default", "e2e"]), list(&["default"]), None],
        "a hard link, a copy, and a deck of no recorded build"
    );
}

/// Scenario: Parse e2e assumption lists naming `claude@release` entries, a release nobody recorded and a number from another agent's range among them, and lists with an entry that is not one: another agent (Codex included, since the Codex activation), the agent's serialized name, a pre-release or build, a missing agent or release, an empty entry, an entry named twice. A list of valid entries gives exactly those pairs; any other entry refuses the whole list, also next to valid ones.
#[spec("inbox/doorbell/053")]
#[test]
fn doorbell_053_the_editor_probe_assumption_refuses_unknown_entries() {
    let parse = parse_assumed_editor_probes;
    assert_eq!(parse(""), Ok(Vec::new()));
    assert_eq!(parse("  "), Ok(Vec::new()));
    assert_eq!(
        parse("claude@2.1.310, claude@2.1.317"),
        Ok(vec![(CLAUDE, v("2.1.310")), (CLAUDE, v("2.1.317"))])
    );
    assert_eq!(
        parse("claude@2.1.399,claude@0.164.0"),
        Ok(vec![(CLAUDE, v("2.1.399")), (CLAUDE, v("0.164.0"))])
    );
    for unknown in [
        "codex@0.164.0",
        "codex@0.160.0",
        "claude@2.1.310, codex@0.164.0",
        "opencode@2.1.310",
        "claude_code@2.1.310",
        "Claude@2.1.310",
        "claude@2.1.310-beta.1",
        "claude@2.1.310+build",
        "claude@2.1",
        "claude",
        "2.1.310",
        "@2.1.310",
        "claude@",
        "claude@2.1.310,",
        "claude@2.1.310,,claude@2.1.317",
        "claude@2.1.310,claude@2.1.310",
    ] {
        assert!(parse(unknown).is_err(), "{unknown:?} was accepted");
        let mixed = format!("claude@2.1.317,{unknown}");
        assert!(parse(&mixed).is_err(), "{mixed:?} was accepted");
    }
}

/// Scenario: Take Claude Code's editor probe out of the facts, give Claude Code 2.1.310 the e2e assumption's verified editor probe, then ask for the permission to arm on Claude Code generations whose header has not arrived, latched nothing, latched another release, or latched 2.1.310. The assumption supplies a probe, never a release: only the generation that latched 2.1.310 itself, with its root bound, is armable; Codex keeps its own facts' probe.
#[spec("inbox/doorbell/053")]
#[test]
fn doorbell_053_the_editor_probe_assumption_never_supplies_a_release() {
    let named = parse_assumed_editor_probes("claude@2.1.310").unwrap();
    let assumed: Vec<_> = named.into_iter().map(|(a, r)| (a, r, PROBE)).collect();
    let facts = &[
        AgentFacts {
            editor_probe: Measurement::Absent,
            ..CLAUDE_FACTS
        },
        CODEX_FACTS,
    ];
    assert_eq!(
        permission(facts, &assumed, &CLAUDE, None, Binding::Bound),
        Permission::Pending
    );
    for latch in [
        LatchedRelease::Unseen,
        LatchedRelease::Conflict,
        LatchedRelease::ScannerGeometry,
        LatchedRelease::ScannerBudget,
    ] {
        assert_eq!(
            permission(facts, &assumed, &CLAUDE, Some(&latch), Binding::Bound),
            Permission::Inert(InertCause::UnknownRelease),
            "{latch:?}"
        );
    }
    for other in ["2.1.311", "2.1.300", "3.0.0"] {
        assert_eq!(
            permission(
                facts,
                &assumed,
                &CLAUDE,
                Some(&LatchedRelease::Known(v(other))),
                Binding::Bound
            ),
            Permission::Inert(InertCause::NoEditorRecord),
            "{other}"
        );
    }
    // Codex is armable on its own facts, named or not.
    assert_eq!(
        permission(
            facts,
            &assumed,
            &CODEX,
            Some(&LatchedRelease::Known(v("2.1.310"))),
            Binding::Bound
        ),
        Permission::Armable
    );
    let own = LatchedRelease::Known(v("2.1.310"));
    assert_eq!(
        permission(facts, &assumed, &CLAUDE, Some(&own), Binding::Waiting),
        Permission::Pending
    );
    assert_eq!(
        permission(facts, &assumed, &CLAUDE, Some(&own), Binding::Bound),
        Permission::Armable
    );
}

//! PRD #740: the desktop GUI's bundles are published by two jobs added to
//! `.github/workflows/release.yml`, and the whole reason they are safe to run
//! on every tag is a property of the job graph rather than of the code inside
//! them:
//!
//! - `desktop-bundle` hangs off `prepare`, **not** `build`, so it runs
//!   concurrently with the CLI matrix and adds nothing to the critical path;
//! - `finalize` — the job that creates the GitHub Release, as a draft since
//!   issue #2878, and uploads the CLI assets — does **not** list either
//!   desktop job in `needs:`, so a bundler that fails, hangs or is skipped
//!   cannot delay or break the CLI half of the draft. Publishing the release
//!   is the `publish` job's, which waits for every job that uploads or attests
//!   an asset; `release_publish_gate` checks that half;
//! - `finalize`'s artifact download is constrained by `pattern:`, because
//!   `merge-multiple: true` otherwise flattens every artifact of the run into
//!   one directory. Whether a desktop bundle appeared in `dist/` would then
//!   depend on which job finished first, and Tauri's `Agent Deck_<v>_amd64.deb`
//!   output name — with a space — would be swept into the release glob and fed
//!   to `task checksums`' `shasum -a 256 dot-agent-deck-*`.
//!
//! Every one of those is a single line that reads as housekeeping and is not.
//! Nothing else checks them: no test can run this workflow, `release.yml` fires
//! only on a tag, and by the time a bad edit is observable a release has
//! already gone out wrong. So these are static assertions over the file — a
//! narrow claim, deliberately: they prove the wiring is what PRD #740 decided,
//! not that a bundle builds.
//!
//! Parsed by indentation rather than with a YAML crate, because the workspace
//! has no YAML dependency and adding one to assert five lines is a poor trade.
//! The parse is strict about what it does not understand: an unrecognised job
//! header or a missing job fails loudly instead of vacuously passing.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

thread_local! {
    // Mutation checks feed the existing guards a changed in-memory workflow.
    // Each nextest test runs in its own process, and this also isolates them
    // if the module is run under the standard test harness.
    static WORKFLOW_OVERRIDE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .to_path_buf()
}

fn workflow() -> String {
    if let Some(text) = WORKFLOW_OVERRIDE.with(|slot| slot.borrow().clone()) {
        return text;
    }
    let path = repo_root().join(".github/workflows/release.yml");
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Split the `jobs:` mapping into `name -> block`, where a block runs from the
/// job's own header to the next 2-space-indented header.
fn jobs(text: &str) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<(String, Vec<String>)> = None;
    let mut in_jobs = false;

    for line in text.lines() {
        if line == "jobs:" {
            in_jobs = true;
            continue;
        }
        if !in_jobs {
            continue;
        }
        let is_job_header = line.starts_with("  ")
            && !line.starts_with("   ")
            && line.trim_end().ends_with(':')
            && !line.trim_start().starts_with('#');
        if is_job_header {
            if let Some((name, body)) = current.take() {
                out.insert(name, body.join("\n"));
            }
            let name = line.trim().trim_end_matches(':').to_string();
            current = Some((name, Vec::new()));
            continue;
        }
        if let Some((_, body)) = current.as_mut() {
            body.push(line.to_string());
        }
    }
    if let Some((name, body)) = current.take() {
        out.insert(name, body.join("\n"));
    }
    out
}

fn job<'a>(all: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    all.get(name).unwrap_or_else(|| {
        panic!(
            "release.yml has no `{name}` job; found {:?}. If a job was renamed, \
             this check needs updating rather than deleting — it guards the \
             property that a desktop bundler cannot break a CLI release.",
            all.keys().collect::<Vec<_>>()
        )
    })
}

/// The `needs:` line of a job block, normalised to a list of job names.
fn needs(block: &str) -> Vec<String> {
    let line = block
        .lines()
        .find(|l| l.trim_start().starts_with("needs:"))
        .unwrap_or_else(|| panic!("job block has no `needs:` line:\n{block}"));
    let value = line.split_once("needs:").expect("needs:").1.trim();
    value
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Code lines alone, so prose about a safety property cannot satisfy it or
/// falsely make another job appear to hold a signing secret.
fn code(block: &str) -> String {
    block
        .lines()
        .map(code_before_comment)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The signing job belongs between the uncredentialed bundle matrix and the
/// publisher. `finalize` must continue to create the draft and upload the CLI
/// assets independently.
#[test]
fn desktop_sign_is_between_bundle_and_publish_off_the_cli_path() {
    let all = jobs(&workflow());
    let sign_needs = needs(&code(job(&all, "desktop-sign")));
    let publish_needs = needs(&code(job(&all, "desktop-publish")));
    let finalize_needs = needs(&code(job(&all, "finalize")));

    assert!(
        sign_needs.contains(&"desktop-bundle".to_string()),
        "`desktop-sign` must need `desktop-bundle`, got {sign_needs:?}"
    );
    assert!(
        publish_needs.contains(&"desktop-sign".to_string()),
        "`desktop-publish` must need `desktop-sign`, got {publish_needs:?}"
    );
    for name in [
        "desktop-bundle",
        "desktop-sign",
        "desktop-publish",
        "attest",
    ] {
        assert!(
            !finalize_needs.contains(&name.to_string()),
            "`finalize` must not need `{name}`, got {finalize_needs:?}"
        );
    }
}

/// The runner that receives a Developer ID private key must never execute a
/// checkout of the release repository.
#[test]
fn desktop_sign_does_not_check_out_repository_code() {
    let all = jobs(&workflow());
    assert!(
        !checks_out(&code(job(&all, "desktop-sign"))),
        "`desktop-sign` must download artifacts without `actions/checkout`"
    );
}

/// A code-line mention outside the signing job makes a secret available to a
/// runner that may execute third-party build code. Comments are deliberately
/// ignored because they can describe the very isolation being guarded here.
#[test]
fn apple_signing_secrets_are_named_only_in_desktop_sign() {
    let workflow = workflow();
    let all = jobs(&workflow);
    let sign = code(job(&all, "desktop-sign"));
    let outside = code(&workflow.replacen(job(&all, "desktop-sign"), "", 1));
    for secret in [
        "APPLE_CERTIFICATE",
        "APPLE_CERTIFICATE_PASSWORD",
        "APPLE_API_KEY",
        "APPLE_API_ISSUER",
        "APPLE_API_KEY_PATH",
    ] {
        assert!(
            sign.contains(secret),
            "`desktop-sign` does not name `{secret}`"
        );
        assert!(
            !outside.contains(secret),
            "`{secret}` appears on a code line outside `desktop-sign`"
        );
    }
}

/// Environment-scoped secrets should be readable by the one signing job.
#[test]
fn desktop_sign_declares_the_signing_environment() {
    let all = jobs(&workflow());
    let sign = code(job(&all, "desktop-sign"));
    let direct = sign
        .lines()
        .any(|l| l.trim() == "environment: desktop-signing");
    let mapping = sign.contains("environment:\n      name: desktop-signing")
        || sign.contains("environment:\n        name: desktop-signing");
    assert!(
        direct || mapping,
        "`desktop-sign` must declare `environment: desktop-signing` (or a mapping with that name)"
    );
}

/// Upload-artifact flattens file modes, so the macOS app must cross the job
/// boundary inside a ditto archive that the signing job restores.
#[test]
fn desktop_app_crosses_the_artifact_boundary_in_a_ditto_archive() {
    let all = jobs(&workflow());
    let bundle = code(job(&all, "desktop-bundle"));
    let sign = code(job(&all, "desktop-sign"));
    let archive = bundle
        .lines()
        .find(|l| l.contains("ditto -c -k --sequesterRsrc --keepParent"));
    assert!(
        archive.is_some_and(|l| l.contains(".app") && l.contains(".zip")),
        "the macOS bundle leg must archive its `.app` as a `.zip` with `ditto -c -k --sequesterRsrc --keepParent`"
    );
    assert!(
        sign.lines()
            .any(|l| l.contains("ditto -x -k") && l.contains(".zip")),
        "`desktop-sign` must restore the zipped app with `ditto -x -k`"
    );
}

/// Tauri's WebView needs JIT under hardened runtime. The entitlement can be
/// inlined in the job or carried as a repository plist named by that job.
#[test]
fn desktop_codesign_uses_runtime_and_jit_entitlements() {
    let all = jobs(&workflow());
    let sign = code(job(&all, "desktop-sign"));
    assert!(
        sign.contains("codesign")
            && sign.contains("--options runtime")
            && sign.contains("--entitlements"),
        "`desktop-sign` must codesign with `--options runtime` and `--entitlements`"
    );
    let inline_jit = sign.contains("com.apple.security.cs.allow-jit");
    let referenced_jit = [
        "desktop/src-tauri/Entitlements.plist",
        "desktop/src-tauri/entitlements.plist",
    ]
    .into_iter()
    .filter(|path| sign.contains(path))
    .any(|path| {
        fs::read_to_string(repo_root().join(path))
            .is_ok_and(|plist| plist.contains("com.apple.security.cs.allow-jit"))
    });
    assert!(
        inline_jit || referenced_jit,
        "the entitlements used by `desktop-sign` must contain `com.apple.security.cs.allow-jit` inline or in its referenced plist"
    );
}

/// An expired certificate is present but unusable; checking only whether the
/// secret is empty would allow a broken release to reach codesign.
/// Scenario: The signing job checks both the one-day failure threshold and the
/// thirty-day warning threshold before it signs an app.
#[test]
fn desktop_sign_checks_certificate_expiry() {
    let all = jobs(&workflow());
    let sign = code(job(&all, "desktop-sign"));
    assert!(
        sign.contains("openssl x509")
            && sign.contains("-enddate")
            && sign.contains("-checkend 86400")
            && sign.contains("-checkend 2592000"),
        "`desktop-sign` must inspect the certificate end date and check both one-day and thirty-day expiry thresholds with `openssl x509 -checkend`"
    );
}

/// Scenario: The signing runner validates the downloaded app archive before
/// the unpack step can write any of its members to disk.
#[test]
fn desktop_sign_validates_archive_before_unpacking() {
    let all = jobs(&workflow());
    let sign = job(&all, "desktop-sign");
    let validate = named_step(sign, "Validate the app archive before extracting it");
    let unpack = named_step(sign, "Unpack the app");
    assert!(
        sign.find(validate).unwrap() < sign.find(unpack).unwrap(),
        "archive validation must precede unpacking"
    );
    assert!(
        code(validate).contains("python3 - \"$APP_ARCHIVE\"")
            && code(unpack).contains("ditto -x -k"),
        "the validator must check APP_ARCHIVE before ditto extracts it"
    );
}

/// Scenario: The Apple intermediate download stays on HTTPS, and the signing
/// runner checks its pinned SHA-256 before importing it into the keychain.
#[test]
fn desktop_sign_pins_apple_intermediate_before_import() {
    let all = jobs(&workflow());
    let step = code(named_step(
        job(&all, "desktop-sign"),
        "Import the certificate into a throwaway keychain",
    ));
    let curl = step
        .lines()
        .find(|line| line.trim_start().starts_with("curl ") && line.contains("DeveloperIDG2CA.cer"))
        .expect("Apple intermediate download");
    assert!(
        curl.contains("--proto '=https'") && curl.contains("--proto-redir '=https'"),
        "Apple intermediate curl must restrict both initial and redirect protocols to HTTPS"
    );
    let pin = step
        .lines()
        .find_map(|line| line.trim().strip_prefix("G2_SHA256="))
        .expect("Apple intermediate digest pin");
    assert!(
        pin.len() == 64 && pin.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Apple intermediate pin must be a SHA-256 digest"
    );
    let hash = step
        .find("got=$(shasum -a 256")
        .expect("digest calculation");
    let compare = step
        .find("if [ \"$got\" != \"$G2_SHA256\" ]; then")
        .expect("digest comparison");
    let failure = step[compare..]
        .find("exit 1")
        .expect("digest mismatch fails")
        + compare;
    let import = step
        .find("security import \"$RUNNER_TEMP/DeveloperIDG2CA.cer\"")
        .expect("intermediate import");
    assert!(
        hash < compare && compare < failure && failure < import,
        "the intermediate must be hashed and rejected on mismatch before security import"
    );
}

/// The two notarization steps each call this script instead of `notarytool
/// submit --wait`, which fails the job on one timed-out status request.
const NOTARY_POLLER_CALLS: [(&str, &str); 2] = [
    (
        "Notarize and staple the app",
        "bash \"$RUNNER_TEMP/notarize.sh\" \"$RUNNER_TEMP/app-for-notary.zip\" \"the app\"",
    ),
    (
        "Sign, notarize and staple the disk image",
        "bash \"$RUNNER_TEMP/notarize.sh\" \"$DMG\" \"the disk image\"",
    ),
];

/// Issue #1325: `--wait` turned one timed-out status poll into a failed
/// release while Apple was still processing, and later accepted, the upload.
/// Scenario: Neither notarization step waits inside notarytool; both submit
/// through the poller, which is written before either runs, and that poller
/// polls with `notarytool info` rather than waiting.
#[test]
fn desktop_sign_polls_notarization_instead_of_waiting() {
    let all = jobs(&workflow());
    let sign = job(&all, "desktop-sign");
    assert!(
        !code(sign).contains("--wait"),
        "`desktop-sign` must not run `notarytool submit --wait`: one failed status poll ends it (issue #1325)"
    );
    let poller = named_step(sign, "Write the notarization poller");
    let poller_code = code(poller);
    assert!(
        poller_code.contains("xcrun notarytool submit")
            && poller_code.contains("xcrun notarytool info")
            && poller_code.contains("> \"$RUNNER_TEMP/notarize.sh\""),
        "the poller step must write a script that submits and then polls with `notarytool info`"
    );
    for (name, call) in NOTARY_POLLER_CALLS {
        let step = named_step(sign, name);
        assert!(
            code(step).lines().any(|line| line.trim() == call),
            "`{name}` must notarize through the poller: {call}"
        );
        assert!(
            sign.find(poller).unwrap() < sign.find(step).unwrap(),
            "the poller must be written before `{name}` runs"
        );
    }
}

/// Scenario: Every third-party action executed beside the signing key is held
/// for manual review by the final matching Renovate rule.
#[test]
fn desktop_sign_actions_are_held_for_manual_review() {
    let config: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("renovate.json")).expect("read renovate.json"),
    )
    .expect("parse renovate.json");
    let rule = config["packageRules"]
        .as_array()
        .and_then(|rules| rules.last())
        .expect("last Renovate package rule");
    let contains = |field: &str, value: &str| {
        rule[field]
            .as_array()
            .is_some_and(|values| values.iter().any(|item| item.as_str() == Some(value)))
    };
    assert!(
        contains("matchManagers", "github-actions")
            && contains("matchFileNames", ".github/workflows/release.yml")
            && rule["automerge"] == false
            && rule["groupName"].is_null()
            && contains("labels", "manual-review"),
        "the last Renovate rule must hold release workflow actions for manual review"
    );
    let all = jobs(&workflow());
    let sign = job(&all, "desktop-sign");
    let actions: Vec<&str> = sign
        .lines()
        .filter_map(|line| line.trim().strip_prefix("- uses: "))
        .filter_map(|reference| reference.split_once('@').map(|(name, _)| name))
        .collect();
    assert!(!actions.is_empty(), "desktop-sign must name its actions");
    for action in actions {
        assert!(
            contains("matchPackageNames", action),
            "desktop-sign action {action} is missing from the manual-review rule"
        );
    }
}

/// The quarantine bypass and unsigned macOS wording belong only to an
/// unsigned macOS artifact. The note must read the signing job's actual output.
#[test]
fn desktop_note_offers_quarantine_bypass_only_when_unsigned() {
    let all = jobs(&workflow());
    let sign = code(job(&all, "desktop-sign"));
    let note = note_step(job(&all, "desktop-publish"));
    assert!(
        sign.contains("signed:"),
        "`desktop-sign` must expose a `signed` job output"
    );
    assert!(
        note.contains("SIGNED: ${{ needs.desktop-sign.outputs.signed }}"),
        "the release-note step must read `needs.desktop-sign.outputs.signed` into `SIGNED`"
    );
    let condition = note.find("if [ \"$SIGNED\" = \"false\" ]; then").unwrap_or_else(|| {
        panic!("the release-note step must open an unsigned-only branch with `if [ \"$SIGNED\" = \"false\" ]; then`")
    });
    let branch = note[condition..]
        .split("\n          fi")
        .next()
        .unwrap_or_default();
    assert!(
        branch.contains("xattr -dr com.apple.quarantine") && branch.contains("unsigned"),
        "the unsigned-only branch must contain both the quarantine workaround and unsigned macOS wording"
    );
}

/// Replace one known line in the real workflow, failing if the workflow has
/// changed enough that the mutation no longer represents the intended edit.
fn replace_once(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "mutation target absent: {from}");
    text.replacen(from, to, 1)
}

/// Scenario: Each signing guard rejects the specific unsafe workflow edit it
/// protects against. A comment naming a secret remains harmless because it
/// gives no job access to that secret.
#[test]
fn desktop_sign_guards_reject_unsafe_workflow_mutations() {
    let original = workflow();
    let xattr_line = original
        .lines()
        .find(|line| line.contains("xattr -dr com.apple.quarantine"))
        .expect("unsigned note contains xattr");
    let without_xattr = replace_once(&original, &format!("{xattr_line}\n"), "");
    let xattr_outside = replace_once(
        &without_xattr,
        "            } >> \"$NOTE\"\n          fi\n",
        &format!("            }} >> \"$NOTE\"\n          fi\n{xattr_line} >> \"$NOTE\"\n"),
    );
    let archive_line = original
        .lines()
        .find(|line| line.contains("ditto -c -k --sequesterRsrc --keepParent"))
        .expect("macOS app archive command");
    let all = jobs(&original);
    let sign = job(&all, "desktop-sign");
    let validator = named_step(sign, "Validate the app archive before extracting it");

    let cases = [
        (
            "secret in desktop-bundle",
            replace_once(
                &original,
                "  desktop-bundle:\n",
                "  desktop-bundle:\n    env:\n      APPLE_CERTIFICATE: ${{ secrets.APPLE_CERTIFICATE }}\n",
            ),
            Some("apple_signing_secrets_are_named_only_in_desktop_sign"),
        ),
        (
            "secret name in a bundle comment",
            replace_once(
                &original,
                "  desktop-bundle:\n",
                "  desktop-bundle:\n    # APPLE_CERTIFICATE stays in desktop-sign only.\n",
            ),
            None,
        ),
        (
            "checkout in desktop-sign",
            replace_once(
                &original,
                "  desktop-sign:\n",
                "  desktop-sign:\n    steps:\n      - uses: actions/checkout@pinned\n",
            ),
            Some("desktop_sign_does_not_check_out_repository_code"),
        ),
        (
            "missing signing environment",
            replace_once(&original, "    environment: desktop-signing\n", ""),
            Some("desktop_sign_declares_the_signing_environment"),
        ),
        (
            "publisher does not need signer",
            replace_once(
                &original,
                "    needs: [prepare, finalize, desktop-bundle, desktop-sign]",
                "    needs: [prepare, finalize, desktop-bundle]",
            ),
            Some("desktop_sign_is_between_bundle_and_publish_off_the_cli_path"),
        ),
        (
            "finalize needs signer",
            replace_once(
                &original,
                "    needs: [prepare, build]",
                "    needs: [prepare, build, desktop-sign]",
            ),
            Some("desktop_sign_is_between_bundle_and_publish_off_the_cli_path"),
        ),
        (
            "missing hardened runtime",
            original.replace("--options runtime", ""),
            Some("desktop_codesign_uses_runtime_and_jit_entitlements"),
        ),
        (
            "missing JIT entitlement",
            original.replace(
                "com.apple.security.cs.allow-jit",
                "com.apple.security.cs.no-jit",
            ),
            Some("desktop_codesign_uses_runtime_and_jit_entitlements"),
        ),
        (
            "raw app artifact",
            replace_once(
                &original,
                archive_line,
                "          cp -R \"$APP\" dist-desktop-app/Agent-Deck.app",
            ),
            Some("desktop_app_crosses_the_artifact_boundary_in_a_ditto_archive"),
        ),
        (
            "missing one-day certificate check",
            replace_once(&original, "-checkend 86400", ""),
            Some("desktop_sign_checks_certificate_expiry"),
        ),
        (
            "missing thirty-day certificate check",
            replace_once(&original, "-checkend 2592000", ""),
            Some("desktop_sign_checks_certificate_expiry"),
        ),
        (
            "missing archive validator",
            replace_once(&original, validator, ""),
            Some("desktop_sign_validates_archive_before_unpacking"),
        ),
        (
            "redirect protocol unrestricted",
            replace_once(
                &original,
                "--proto-redir '=https' -fsSL --retry 3",
                "-fsSL --retry 3",
            ),
            Some("desktop_sign_pins_apple_intermediate_before_import"),
        ),
        (
            "missing intermediate digest comparison",
            replace_once(
                &original,
                "if [ \"$got\" != \"$G2_SHA256\" ]; then",
                "if false; then",
            ),
            Some("desktop_sign_pins_apple_intermediate_before_import"),
        ),
        (
            "new unreviewed signing action",
            replace_once(
                &original,
                "  desktop-sign:\n",
                "  desktop-sign:\n    steps:\n      - uses: actions/cache@pinned\n",
            ),
            Some("desktop_sign_actions_are_held_for_manual_review"),
        ),
        (
            "quarantine workaround outside unsigned branch",
            xattr_outside,
            Some("desktop_note_offers_quarantine_bypass_only_when_unsigned"),
        ),
        (
            "disk image notarization waits again",
            replace_once(
                &original,
                NOTARY_POLLER_CALLS[1].1,
                "xcrun notarytool submit \"$DMG\" --wait --timeout 75m --output-format json",
            ),
            Some("desktop_sign_polls_notarization_instead_of_waiting"),
        ),
        (
            "app notarization bypasses the poller",
            replace_once(
                &original,
                NOTARY_POLLER_CALLS[0].1,
                "xcrun notarytool submit \"$RUNNER_TEMP/app-for-notary.zip\" --output-format json",
            ),
            Some("desktop_sign_polls_notarization_instead_of_waiting"),
        ),
    ];

    let guards: [(&str, fn()); 12] = [
        (
            "desktop_sign_is_between_bundle_and_publish_off_the_cli_path",
            desktop_sign_is_between_bundle_and_publish_off_the_cli_path,
        ),
        (
            "desktop_sign_does_not_check_out_repository_code",
            desktop_sign_does_not_check_out_repository_code,
        ),
        (
            "apple_signing_secrets_are_named_only_in_desktop_sign",
            apple_signing_secrets_are_named_only_in_desktop_sign,
        ),
        (
            "desktop_sign_declares_the_signing_environment",
            desktop_sign_declares_the_signing_environment,
        ),
        (
            "desktop_app_crosses_the_artifact_boundary_in_a_ditto_archive",
            desktop_app_crosses_the_artifact_boundary_in_a_ditto_archive,
        ),
        (
            "desktop_codesign_uses_runtime_and_jit_entitlements",
            desktop_codesign_uses_runtime_and_jit_entitlements,
        ),
        (
            "desktop_sign_checks_certificate_expiry",
            desktop_sign_checks_certificate_expiry,
        ),
        (
            "desktop_note_offers_quarantine_bypass_only_when_unsigned",
            desktop_note_offers_quarantine_bypass_only_when_unsigned,
        ),
        (
            "desktop_sign_validates_archive_before_unpacking",
            desktop_sign_validates_archive_before_unpacking,
        ),
        (
            "desktop_sign_pins_apple_intermediate_before_import",
            desktop_sign_pins_apple_intermediate_before_import,
        ),
        (
            "desktop_sign_actions_are_held_for_manual_review",
            desktop_sign_actions_are_held_for_manual_review,
        ),
        (
            "desktop_sign_polls_notarization_instead_of_waiting",
            desktop_sign_polls_notarization_instead_of_waiting,
        ),
    ];
    for (label, mutated, expected) in cases {
        WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = Some(mutated));
        let failed: Vec<&str> = guards
            .iter()
            .filter_map(|(name, guard)| std::panic::catch_unwind(guard).is_err().then_some(*name))
            .collect();
        WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = None);
        let mut expected = expected.into_iter().collect::<Vec<_>>();
        if label == "checkout in desktop-sign" {
            expected.push("desktop_sign_actions_are_held_for_manual_review");
        }
        assert_eq!(failed, expected, "{label}");
    }
}

/// Return the complete named step, including its run block, from a job.
fn named_step<'a>(block: &'a str, name: &str) -> &'a str {
    let header = format!("      - name: {name}\n");
    let start = block
        .find(&header)
        .unwrap_or_else(|| panic!("missing step: {name}"));
    let rest = &block[start + header.len()..];
    let end = rest
        .find("\n      - ")
        .map_or(block.len(), |pos| start + header.len() + pos + 1);
    &block[start..end]
}

/// Lift an actual shell body out of the workflow so runtime tests cannot
/// pass against a copy that differs from the release step.
// These runtime fixtures execute macOS Bash steps with a Unix-only PATH.
// Windows can find the unusable WSL bash stub, so keep the fixtures on Unix.
#[cfg(unix)]
fn step_script(name: &str) -> String {
    job_step_script("desktop-sign", name)
}

/// [`step_script`] for a step of any job.
#[cfg(unix)]
fn job_step_script(job_name: &str, name: &str) -> String {
    let all = jobs(&workflow());
    let step = named_step(job(&all, job_name), name);
    let mut lines = step.lines();
    let run = lines
        .find(|line| line.trim() == "run: |")
        .unwrap_or_else(|| panic!("{name} has no run block"));
    let indent = run.len() - run.trim_start().len();
    lines
        .take_while(|line| line.trim().is_empty() || line.len() - line.trim_start().len() > indent)
        .map(|line| {
            line.strip_prefix(" ".repeat(indent + 2).as_str())
                .unwrap_or(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(unix)]
fn signing_classifier_script() -> String {
    let script = step_script("Classify the signing credentials");
    assert!(script.contains("mode=signed") && script.contains("mode=unsigned"));
    script
}

/// Scenario: The release workflow's credential classifier chooses unsigned
/// only when all five values are absent and signed only when all are present.
/// Partial and empty credentials fail without printing values or executing a
/// shell command embedded in a value.
#[cfg(unix)]
#[test]
fn desktop_sign_classifier_handles_real_shell_inputs() {
    use std::process::Command;
    if Command::new("bash").arg("--version").output().is_err() {
        println!("SKIP: bash is unavailable");
        return;
    }
    let script = signing_classifier_script();
    let dir = tempfile::tempdir().expect("tempdir");
    let output_path = dir.path().join("github-output");
    let names = [
        "APPLE_CERTIFICATE",
        "APPLE_CERTIFICATE_PASSWORD",
        "APPLE_API_KEY",
        "APPLE_API_ISSUER",
        "APPLE_API_KEY_PATH",
    ];
    let values = [
        "certificate-marker-48c1",
        "password-marker-c88a",
        "api-key-marker-750f",
        "issuer-marker-e344",
        "api-path-marker-a059",
    ];
    let run = |provided: &[(&str, &str)]| {
        let _ = fs::remove_file(&output_path);
        let mut cmd = Command::new("bash");
        cmd.arg("-c")
            .arg(&script)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GITHUB_OUTPUT", &output_path);
        for &(name, value) in provided {
            cmd.env(name, value);
        }
        let result = cmd.output().expect("run classifier with bash");
        let written = fs::read_to_string(&output_path).unwrap_or_default();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        (result.status, written, log)
    };

    let (status, written, _) = run(&[]);
    assert!(status.success(), "all absent should choose unsigned");
    assert_eq!(written, "mode=unsigned\n");

    let all = names.into_iter().zip(values).collect::<Vec<_>>();
    let (status, written, _) = run(&all);
    assert!(status.success(), "all present should choose signed");
    assert_eq!(written, "mode=signed\n");

    for (missing, name) in names.iter().enumerate() {
        let partial = all
            .iter()
            .enumerate()
            .filter_map(|(index, pair)| (index != missing).then_some(*pair))
            .collect::<Vec<_>>();
        let (status, written, log) = run(&partial);
        assert!(!status.success(), "missing {name} should fail");
        assert!(written.is_empty(), "partial input must not select a mode");
        for value in values {
            assert!(
                !log.contains(value) && !written.contains(value),
                "the error for missing {} exposed a credential value",
                name
            );
        }
    }

    let mut empty = all.clone();
    empty[0].1 = "";
    let (status, written, log) = run(&empty);
    assert!(!status.success(), "a set-but-empty value should fail");
    assert!(
        written.is_empty(),
        "empty credential must not select a mode"
    );
    for value in values {
        assert!(
            !log.contains(value),
            "empty-value error exposed a credential value"
        );
    }

    let marker = dir.path().join("unexpected-command-execution");
    let injection = format!("$(touch {})", marker.display());
    let mut injected = all.clone();
    injected[0].1 = &injection;
    let (status, written, _) = run(&injected);
    assert!(
        status.success(),
        "a nonempty literal value should count as present"
    );
    assert_eq!(written, "mode=signed\n");
    assert!(
        !marker.exists(),
        "classifier executed a command inside a value"
    );
}

/// Scenario: The release workflow's real archive validator accepts ordinary,
/// framework-style and AppleDouble app zips. It rejects metadata for another
/// app, disguised AppleDouble directories, symlinks inside metadata, and unsafe paths, links, modes or archives.
#[cfg(unix)]
#[test]
fn desktop_sign_archive_validator_handles_real_zip_inputs() {
    use std::process::Command;
    for tool in ["bash", "python3"] {
        if Command::new(tool).arg("--version").output().is_err() {
            println!("SKIP: {tool} is unavailable");
            return;
        }
    }
    let script = step_script("Validate the app archive before extracting it");
    let dir = tempfile::tempdir().expect("tempdir");
    let make_zips = r#"
import pathlib, stat, sys, zipfile
root = pathlib.Path(sys.argv[1])
app = 'Agent Deck.app/'
base = app + 'Contents/'

def add(z, name, data=b'', mode=None):
    info = zipfile.ZipInfo(name)
    info.create_system = 3
    if mode is not None:
        info.external_attr = mode << 16
    z.writestr(info, data)

def zip_case(name, extra):
    with zipfile.ZipFile(root / (name + '.zip'), 'w') as z:
        add(z, base + 'MacOS/Agent Deck', b'bin', stat.S_IFREG | 0o755)
        extra(z)

zip_case('benign', lambda z: None)
def framework(z):
    prefix = base + 'Frameworks/Widget.framework/Versions/'
    add(z, prefix + 'A/Widget', b'framework', stat.S_IFREG | 0o644)
    add(z, prefix + 'Current', b'A', stat.S_IFLNK | 0o777)
    add(z, base + 'Frameworks/Widget.framework/Widget', b'Versions/Current/Widget', stat.S_IFLNK | 0o777)
zip_case('framework', framework)
zip_case('appledouble-nested', lambda z: add(z, '__MACOSX/Agent Deck.app/Contents/._Info.plist', b'metadata'))
zip_case('appledouble-app-root', lambda z: add(z, '__MACOSX/._Agent Deck.app', b'metadata'))
zip_case('appledouble-app-root-dir', lambda z: add(z, '__MACOSX/._Agent Deck.app/', mode=stat.S_IFDIR | 0o755))
zip_case('appledouble-app-root-child', lambda z: add(z, '__MACOSX/._Agent Deck.app/x', b'x'))
zip_case('appledouble-other-root', lambda z: add(z, '__MACOSX/._Other.app', b'metadata'))
zip_case('macosx-other-app', lambda z: add(z, '__MACOSX/Other.app/x', b'x'))
zip_case('macosx-symlink', lambda z: add(z, '__MACOSX/Agent Deck.app/Contents/._Alias', b'Info.plist', stat.S_IFLNK | 0o777))
zip_case('dotdot', lambda z: add(z, app + '../escape', b'x'))
zip_case('absolute', lambda z: add(z, '/etc/x', b'x'))
zip_case('second-top', lambda z: add(z, 'Other.app/Contents/x', b'x'))
zip_case('absolute-link', lambda z: add(z, base + 'bad-link', b'/etc', stat.S_IFLNK | 0o777))
def escaping_chain(z):
    add(z, base + 'first', b'second', stat.S_IFLNK | 0o777)
    add(z, base + 'second', b'../../../outside', stat.S_IFLNK | 0o777)
zip_case('escaping-chain', escaping_chain)
def beneath_link(z):
    add(z, base + 'pivot', b'MacOS', stat.S_IFLNK | 0o777)
    add(z, base + 'pivot/evil', b'x')
zip_case('beneath-link', beneath_link)
def duplicate(z):
    add(z, base + 'Readme', b'a')
    add(z, base + 'README', b'b')
zip_case('casefold-duplicate', duplicate)
zip_case('fifo', lambda z: add(z, base + 'pipe', b'', stat.S_IFIFO | 0o644))
(root / 'nonzip.zip').write_bytes(b'not a zip file')
"#;
    let generated = Command::new("python3")
        .arg("-c")
        .arg(make_zips)
        .arg(dir.path())
        .output()
        .expect("generate zip fixtures");
    assert!(
        generated.status.success(),
        "zip fixture generation failed: {}",
        String::from_utf8_lossy(&generated.stderr)
    );

    let cases = [
        ("benign", true),
        ("framework", true),
        ("appledouble-nested", true),
        ("appledouble-app-root", true),
        ("appledouble-app-root-dir", false),
        ("appledouble-app-root-child", false),
        ("appledouble-other-root", false),
        ("macosx-other-app", false),
        ("macosx-symlink", false),
        ("dotdot", false),
        ("absolute", false),
        ("second-top", false),
        ("absolute-link", false),
        ("escaping-chain", false),
        ("beneath-link", false),
        ("casefold-duplicate", false),
        ("fifo", false),
        ("nonzip", false),
    ];
    for (name, accepted) in cases {
        let result = Command::new("bash")
            .arg("-c")
            .arg(&script)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("APP_ARCHIVE", dir.path().join(format!("{name}.zip")))
            .output()
            .expect("run archive validator");
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            result.status.success(),
            accepted,
            "{name}: unexpected exit status {:?}; log:\n{log}",
            result.status.code()
        );
        let marker = if accepted {
            "app archive OK:"
        } else {
            "::error::"
        };
        assert!(
            log.contains(marker),
            "{name}: missing {marker:?}; log:\n{log}"
        );
    }
}

/// The submission id the stubbed `xcrun` hands back from `notarytool submit`.
#[cfg(unix)]
const STUB_SUBMISSION_ID: &str = "9d0a17b7-6528-4123-92d0-f0f8e4391817";

/// Stands in for `xcrun notarytool` on a Linux host. Each `info` call answers
/// with the next line of `responses` (the last line repeats): `timeout` fails
/// the request the way run 36209188544's did, `garbage` exits 0 with output
/// that is not JSON, and anything else is reported as the status.
#[cfg(unix)]
const STUB_XCRUN: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "$STUB_DIR/calls"
[ "$1" = notarytool ] || exit 64
case "$2" in
  submit)
    case "$(cat "$STUB_DIR/submit")" in
      ok) printf '{"id":"%s","message":"Successfully uploaded file"}\n' "$STUB_ID" ;;
      no-id) printf '{"message":"Successfully uploaded file"}\n' ;;
      *) echo 'Error: upload failed' >&2; exit 1 ;;
    esac
    ;;
  info)
    n=$(( $(cat "$STUB_DIR/polls" 2>/dev/null || echo 0) + 1 ))
    echo "$n" > "$STUB_DIR/polls"
    line=$(sed -n "${n}p" "$STUB_DIR/responses")
    [ -n "$line" ] || line=$(tail -n 1 "$STUB_DIR/responses")
    case "$line" in
      timeout)
        echo 'Error: Error Domain=NSURLErrorDomain Code=-1001 "The request timed out."' >&2
        exit 69
        ;;
      garbage) echo 'not json' ;;
      *) printf '{"id":"%s","status":"%s"}\n' "$3" "$line" ;;
    esac
    ;;
  log) echo "notary log for $3" ;;
  *) exit 64 ;;
esac
"#;

#[cfg(unix)]
struct NotaryRun {
    ok: bool,
    log: String,
    calls: Vec<String>,
}

/// Write the real poller with the workflow's own step, then run it against the
/// stubbed `xcrun`, the way both notarization steps call it. `None` when bash
/// or python3 cannot run here.
#[cfg(unix)]
fn run_notarization(submit: &str, responses: &[&str], deadline_secs: u32) -> Option<NotaryRun> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    let usable = Command::new("bash")
        .args(["-c", "command -v python3"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !usable {
        return None;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let runner_temp = dir.path().join("runner-temp");
    let stub_dir = dir.path().join("stub");
    let bin = dir.path().join("bin");
    for d in [&runner_temp, &stub_dir, &bin] {
        fs::create_dir_all(d).expect("create fixture directory");
    }
    let written = Command::new("bash")
        .arg("-c")
        .arg(step_script("Write the notarization poller"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("RUNNER_TEMP", &runner_temp)
        .output()
        .expect("run the poller-writing step");
    assert!(
        written.status.success(),
        "writing the poller failed: {}",
        String::from_utf8_lossy(&written.stderr)
    );
    let xcrun = bin.join("xcrun");
    fs::write(&xcrun, STUB_XCRUN).expect("write stub xcrun");
    fs::set_permissions(&xcrun, fs::Permissions::from_mode(0o755)).expect("chmod stub xcrun");
    fs::write(stub_dir.join("submit"), submit).expect("seed submit outcome");
    fs::write(stub_dir.join("responses"), responses.join("\n") + "\n").expect("seed responses");
    let out = Command::new("bash")
        .arg(runner_temp.join("notarize.sh"))
        .arg(dir.path().join("app-for-notary.zip"))
        .arg("the app")
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("RUNNER_TEMP", &runner_temp)
        .env("STUB_DIR", &stub_dir)
        .env("STUB_ID", STUB_SUBMISSION_ID)
        .env("APPLE_API_KEY", "key-id-marker-51d0")
        .env("APPLE_API_ISSUER", "issuer-marker-0c7e")
        .env("NOTARY_POLL_SECS", "0")
        .env("NOTARY_DEADLINE_SECS", deadline_secs.to_string())
        .output()
        .expect("run the poller");
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !log.contains("key-id-marker-51d0") && !log.contains("issuer-marker-0c7e"),
        "the poller printed a credential value:\n{log}"
    );
    let calls = fs::read_to_string(stub_dir.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    Some(NotaryRun {
        ok: out.status.success(),
        log,
        calls,
    })
}

#[cfg(unix)]
fn count_calls(run: &NotaryRun, verb: &str) -> usize {
    let prefix = format!("notarytool {verb} ");
    run.calls.iter().filter(|c| c.starts_with(&prefix)).count()
}

/// Scenario: The real notarization poller, run against a stubbed xcrun, keeps
/// polling through a timed-out request and an unparseable answer and passes
/// once Apple reports Accepted. Invalid and Rejected fail with the notary log,
/// no verdict by the deadline fails naming the submission, and a failed upload
/// fails without polling.
#[cfg(unix)]
#[test]
fn desktop_sign_notarization_poller_retries_until_a_verdict() {
    let Some(run) = run_notarization(
        "ok",
        &["timeout", "In Progress", "garbage", "Accepted"],
        600,
    ) else {
        println!("SKIP: bash or python3 is unavailable");
        return;
    };
    assert!(
        run.ok,
        "transient failures then Accepted must pass:\n{}",
        run.log
    );
    assert_eq!(count_calls(&run, "submit"), 1, "{:?}", run.calls);
    assert_eq!(count_calls(&run, "info"), 4, "{:?}", run.calls);
    assert_eq!(count_calls(&run, "log"), 0, "{:?}", run.calls);
    assert!(
        run.calls.iter().all(|c| !c.contains("--wait")),
        "{:?}",
        run.calls
    );
    assert!(
        run.calls
            .iter()
            .filter(|c| c.starts_with("notarytool info "))
            .all(|c| c.starts_with(&format!("notarytool info {STUB_SUBMISSION_ID} "))),
        "every poll must ask about the submitted id: {:?}",
        run.calls
    );
    assert!(!run.log.contains("::error::"), "{}", run.log);

    for verdict in ["Invalid", "Rejected"] {
        let run = run_notarization("ok", &["timeout", verdict], 600).expect("tools checked above");
        assert!(!run.ok, "{verdict} must fail:\n{}", run.log);
        assert!(
            run.log.contains(&format!("returned status '{verdict}'"))
                && run.log.contains(STUB_SUBMISSION_ID)
                && run
                    .log
                    .contains(&format!("notary log for {STUB_SUBMISSION_ID}")),
            "{verdict} must name the submission and print its notary log:\n{}",
            run.log
        );
        assert_eq!(count_calls(&run, "info"), 2, "{:?}", run.calls);
    }

    let run = run_notarization("ok", &["In Progress"], 0).expect("tools checked above");
    assert!(
        !run.ok,
        "no verdict by the deadline must fail:\n{}",
        run.log
    );
    assert!(
        run.log.contains("::error::no notarization verdict")
            && run
                .log
                .contains(&format!("xcrun notarytool info {STUB_SUBMISSION_ID}")),
        "the deadline failure must name the submission and how to check it:\n{}",
        run.log
    );
    assert_eq!(count_calls(&run, "log"), 0, "{:?}", run.calls);

    for submit in ["fail", "no-id"] {
        let run = run_notarization(submit, &["Accepted"], 600).expect("tools checked above");
        assert!(!run.ok, "submit outcome {submit} must fail:\n{}", run.log);
        assert!(run.log.contains("::error::"), "{}", run.log);
        assert_eq!(
            count_calls(&run, "info"),
            0,
            "{submit}: nothing to poll without a submission id: {:?}",
            run.calls
        );
    }
}

/// Scenario: A workflow whose poller treats a failed status request as a
/// verdict, the pre-#1325 behaviour, fails the retry test above.
#[cfg(unix)]
#[test]
fn desktop_sign_notarization_poller_mutation_without_retry_is_caught() {
    let original = workflow();
    let mutated = replace_once(
        &original,
        "              status=$(field \"$work/info.json\" status)\n            fi\n",
        "              status=$(field \"$work/info.json\" status)\n            else\n              exit 1\n            fi\n",
    );
    WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = Some(mutated));
    let run = run_notarization("ok", &["timeout", "Accepted"], 600);
    WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    let Some(run) = run else {
        println!("SKIP: bash or python3 is unavailable");
        return;
    };
    assert!(
        !run.ok,
        "a poller that stops on a failed request must not pass the transient-failure case:\n{}",
        run.log
    );
    let control =
        run_notarization("ok", &["timeout", "Accepted"], 600).expect("tools checked above");
    assert!(
        control.ok,
        "the unmutated poller must pass:\n{}",
        control.log
    );
}

#[test]
fn finalize_does_not_wait_on_the_desktop_jobs() {
    let all = jobs(&workflow());
    let finalize = needs(job(&all, "finalize"));

    for forbidden in ["desktop-bundle", "desktop-publish", "attest"] {
        assert!(
            !finalize.iter().any(|n| n == forbidden),
            "`finalize` lists `{forbidden}` in needs: {finalize:?}.\n\
             `finalize` creates the draft GitHub Release and uploads the CLI \
             assets; making it wait on a Tauri bundle would hold the CLI half \
             of the draft behind the bundler for nothing. Waiting for every \
             asset is the `publish` job's (issue #2878). PRD #740 Decision 4."
        );
    }
    assert_eq!(
        finalize,
        vec!["prepare".to_string(), "build".to_string()],
        "`finalize` should still depend on exactly prepare and build"
    );
}

#[test]
fn desktop_bundle_runs_beside_the_cli_matrix_not_after_it() {
    let all = jobs(&workflow());
    let bundle = needs(job(&all, "desktop-bundle"));

    assert_eq!(
        bundle,
        vec!["prepare".to_string()],
        "`desktop-bundle` must depend on `prepare` alone, got {bundle:?}. \
         Depending on `build` would serialize the bundle behind the CLI matrix \
         and put it on the critical path, which is exactly what PRD #740 \
         Decision 4's topology exists to avoid."
    );
}

#[test]
fn desktop_publish_waits_for_the_release_to_exist() {
    let all = jobs(&workflow());
    let publish = needs(job(&all, "desktop-publish"));

    assert!(
        publish.iter().any(|n| n == "finalize"),
        "`desktop-publish` must wait on `finalize`, got {publish:?}: it uploads \
         to the draft release that `finalize` creates, so without this it races \
         a release that may not exist yet."
    );
    assert!(
        publish.iter().any(|n| n == "desktop-bundle"),
        "`desktop-publish` must wait on `desktop-bundle`, got {publish:?}"
    );
}

#[test]
fn finalize_downloads_only_the_cli_artifacts() {
    let all = jobs(&workflow());
    let finalize = job(&all, "finalize");

    assert!(
        finalize.contains("pattern: dot-agent-deck-*"),
        "`finalize`'s download-artifact step must carry \
         `pattern: dot-agent-deck-*`.\n\
         `merge-multiple: true` flattens every artifact of the run into one \
         directory, so without a pattern whether a desktop bundle lands in \
         `dist/` depends on which job finished first. It would then be swept \
         into the release by the `dist/dot-agent-deck-*` glob and handed to \
         `task checksums`, whose `shasum -a 256 dot-agent-deck-*` cannot cope \
         with the space in Tauri's `Agent Deck_<version>_amd64.deb`."
    );
}

#[test]
fn desktop_artifacts_are_named_outside_the_cli_pattern() {
    let all = jobs(&workflow());
    let bundle = job(&all, "desktop-bundle");

    assert!(
        bundle.contains("name: desktop-bundle-${{ matrix.asset_suffix }}"),
        "`desktop-bundle`'s upload-artifact name must stay outside the \
         `dot-agent-deck-*` pattern that `finalize` selects on. Naming the \
         ARTIFACT `dot-agent-deck-desktop-…` would re-open the collision that \
         `pattern:` closes — note the FILES inside are named \
         `dot-agent-deck-desktop-*` on purpose; it is the artifact name \
         that must differ."
    );
}

/// Greptile P1 on #768, and a good catch: `fail-fast: false` on the matrix was
/// doing less than it looked like. It stops a failing leg from CANCELLING its
/// sibling, so both legs run and both upload — but `needs:` on a matrix job
/// resolves to the AGGREGATE result, so a single failed leg still skipped
/// `desktop-publish` and threw the surviving platform's bundle away. The bundle
/// was built, uploaded, and then silently discarded.
///
/// The fix is to gate `desktop-publish` on the release object existing rather
/// than on every leg succeeding. This test exists because the original wiring
/// tests asserted the `needs:` edges and still missed it: the edge was right,
/// its aggregate semantics were not.
#[test]
fn a_failed_platform_leg_still_publishes_the_other() {
    let all = jobs(&workflow());
    let publish = job(&all, "desktop-publish");

    let condition = publish
        .lines()
        .find(|l| l.trim_start().starts_with("if:"))
        .unwrap_or_else(|| panic!("desktop-publish has no `if:` condition:\n{publish}"));

    assert!(
        condition.contains("!cancelled()"),
        "`desktop-publish` must run with `!cancelled()` rather than inheriting \
         the aggregate success of the `desktop-bundle` matrix. Without it, one \
         platform's bundler failure skips publication entirely and discards the \
         OTHER platform's good bundle — which `fail-fast: false` cannot prevent, \
         because it governs cancellation, not the aggregate result.\n\
         Found: {condition}"
    );
    assert!(
        condition.contains("needs.finalize.result == 'success'"),
        "`desktop-publish` must still require that `finalize` succeeded — there \
         is no release object to upload to otherwise, and `!cancelled()` alone \
         would let it try.\nFound: {condition}"
    );
}

/// The other half of the same fix: uploading a partial matrix to the draft is
/// allowed, but it must be loud. Since issue #2878 the draft is not published
/// without the missing platform, and the log is where a person reads which one
/// it is.
#[test]
fn a_partial_desktop_publish_is_not_silent() {
    let all = jobs(&workflow());
    let publish = job(&all, "desktop-publish");

    assert!(
        publish.contains("::warning::no bundle for"),
        "`desktop-publish` must warn per missing platform when it publishes a \
         partial set, and must fail outright when there is nothing to publish."
    );
    assert!(
        publish.contains("::error::every desktop-bundle leg failed"),
        "`desktop-publish` must fail with an explicit message when no leg \
         produced an artifact, rather than surfacing download-artifact's \
         `Unable to find any artifacts` and leaving the cause to be guessed."
    );
}

/// A green run with a missing artifact is the failure mode that matters here,
/// so the desktop jobs must be allowed to go red.
///
/// Scoped to JOB-level `continue-on-error`, which is the one that suppresses a
/// whole job's result. A STEP-level one is a different thing and is legitimate:
/// `desktop-publish`'s download step carries it precisely so a partial matrix
/// reaches the guard step that reports which platform is missing, instead of
/// dying on `download-artifact`'s own less useful error. An earlier version of
/// this test forbade the string anywhere in the block and so fired on that fix
/// — right instinct, wrong resolution.
#[test]
fn desktop_jobs_do_not_swallow_their_own_failures() {
    let all = jobs(&workflow());
    for name in ["desktop-bundle", "desktop-publish"] {
        let block = job(&all, name);
        let job_level = block.lines().any(|l| {
            l.starts_with("    ")
                && !l.starts_with("     ")
                && l.trim_start().starts_with("continue-on-error:")
        });
        assert!(
            !job_level,
            "`{name}` sets a JOB-level continue-on-error. That only hides a \
             failure: the run stays green while the draft release waits for an \
             artifact that never comes (issue #2878). PRD #740 Decision 4."
        );
    }
}

/// Not a wiring property, but the same class of single line that reads as
/// housekeeping: without it, one platform's bundler failure cancels the other's
/// in-flight job and a recoverable macOS build is thrown away.
#[test]
fn one_platforms_bundler_failure_does_not_cancel_the_other() {
    let all = jobs(&workflow());
    let bundle = job(&all, "desktop-bundle");
    assert!(
        bundle.contains("fail-fast: false"),
        "`desktop-bundle` must set `fail-fast: false`, or an AppImage fetch \
         timeout on Linux cancels an otherwise-good macOS dmg."
    );
}

/// PRD #757 takes the free half of artifact trust: every published asset gets
/// SLSA build provenance from `actions/attest-build-provenance`, signed with a
/// short-lived Sigstore certificate obtained through the job's OIDC token. It
/// is the only half that reaches Linux at all, since `dpkg -i` verifies no
/// package signature.
///
/// Two properties of the job matter and neither is visible in review:
///
/// It must stay **off `finalize`'s path**, like `desktop-bundle` before it: an
/// attestation-service blip must not stop the CLI assets reaching the draft.
/// That half is covered by [`finalize_does_not_wait_on_the_desktop_jobs`],
/// extended here to name `attest` too. It does hold up publishing: the
/// `publish` job waits for it and refuses an unattested asset (issue #2878).
///
/// And it must **not be gated on the desktop matrix succeeding**. `needs:` on a
/// matrix job resolves to the aggregate, so `needs: desktop-publish` alone would
/// skip attestation of the CLI binaries whenever a bundler leg failed --
/// exactly the defect Greptile's P1 on #768 found in `desktop-publish` itself.
/// The gate is on the release object existing.
#[test]
fn attestation_is_off_the_critical_path_and_not_hostage_to_the_desktop_matrix() {
    let all = jobs(&workflow());
    let attest = job(&all, "attest");

    let finalize = needs(job(&all, "finalize"));
    assert!(
        !finalize.iter().any(|n| n == "attest"),
        "`finalize` lists `attest` in needs: {finalize:?}. Attestation runs \
         over the assets `finalize` uploads, so it cannot come first. Same \
         topology rule as the desktop jobs -- PRD #740 Decision 4, PRD #757."
    );

    let gate = attest
        .lines()
        .map(code_before_comment)
        .find(|l| l.trim_start().starts_with("if:"))
        .unwrap_or_else(|| panic!("`attest` has no `if:` gate:\n{attest}"));
    assert!(
        gate.contains("needs.finalize.result == 'success'"),
        "`attest` must gate on the release object existing, got `{}`. Gating on \
         `desktop-publish` succeeding instead would discard the CLI binaries' \
         attestations every time a bundler leg failed, because `needs:` on a \
         matrix job resolves to the AGGREGATE result. That is the defect \
         Greptile's P1 on #768 found one job over.",
        gate.trim()
    );
}

/// The whole security argument for attestation is that it needs no secret: the
/// signing certificate is short-lived and comes from Sigstore via the job's
/// OIDC token, so there is no private key in this repository to leak, rotate,
/// or have revoked. PRD #757 Decision 5 is what the alternative would have
/// cost.
///
/// That argument is a property of the job's `permissions:` block, and the
/// natural future edit -- someone adds a credential here to sign something as
/// well -- is a one-line change that reads as a convenience. So the block is
/// pinned: exactly the three scopes attestation needs, and nothing that could
/// carry or reach a signing key.
#[test]
fn the_attest_job_holds_no_credential_and_needs_none() {
    let all = jobs(&workflow());
    let attest = job(&all, "attest");
    let code: String = attest
        .lines()
        .map(code_before_comment)
        .collect::<Vec<_>>()
        .join("\n");

    for required in ["id-token: write", "attestations: write"] {
        assert!(
            code.contains(required),
            "`attest` must declare `{required}`. Job-level permissions REPLACE \
             the workflow-level set, so omitting one does not fall back to a \
             default -- the OIDC token or the attestation write is simply \
             absent and the action fails at the end of a release."
        );
    }
    assert!(
        !code.contains("contents: write"),
        "`attest` must not take `contents: write`. It downloads artifacts and \
         calls the attestation API; nothing in it writes to the repository, and \
         a job-level permissions block is the one place that scope can be \
         narrowed from the workflow-level default."
    );
    assert!(
        !code.contains("secrets."),
        "`attest` references a secret. The entire argument for provenance over \
         code signing (PRD #757 Decisions 2 and 5) is that it needs no \
         credential -- the certificate is short-lived and comes from Sigstore \
         through `id-token`. A secret here means something else is going on, \
         and it should be reviewed rather than inherited."
    );
}

/// The code lines of `desktop-publish`'s "Note the desktop app and how it is
/// signed in the release body" step, from its `name:` to the next step at the
/// same indentation.
///
/// Scoped to the step rather than the job because the two assertions below are
/// substring checks, and over a whole job block a substring can be satisfied by
/// something that is not the note at all -- a later step that happens to
/// mention `dpkg`, or a `System Settings` reference in an unrelated `echo`.
/// The guard would then pass while the note itself had been gutted, which is
/// the one outcome it exists to prevent. (Greptile's read of PR #879, and a
/// fair one.)
///
/// Comments are stripped by [`code_before_comment`] for the reason its own
/// docstring gives, and it matters in the worst direction here: the note step
/// carries prose *about* the routes it offers, so an unstripped block could be
/// satisfied by a comment explaining the rule instead of by the rule.
fn note_step(block: &str) -> String {
    let mut lines = block
        .lines()
        .skip_while(|l| !l.contains("Note the desktop app and how it is signed"));
    let first = lines.next().unwrap_or_else(|| {
        panic!(
            "`desktop-publish` has no \"Note the desktop app and how it is signed\" step:\n{block}"
        )
    });
    let indent = first.len() - first.trim_start().len();
    std::iter::once(first)
        .chain(lines.take_while(|l| {
            let trimmed = l.trim_start();
            trimmed.is_empty() || l.len() - trimmed.len() > indent || !trimmed.starts_with("- ")
        }))
        .map(code_before_comment)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scenario: Re-running either desktop producer replaces its earlier artifact
/// instead of failing when the same artifact name already exists in the run.
#[test]
fn desktop_uploads_replace_artifacts_on_rerun() {
    let all = jobs(&workflow());
    for name in ["desktop-bundle", "desktop-sign"] {
        let uploads: Vec<String> = steps(job(&all, name))
            .into_iter()
            .map(|step| step_code(&step))
            .filter(|step| step.contains("actions/upload-artifact@"))
            .collect();
        assert!(
            !uploads.is_empty(),
            "{name} has no artifact uploads to guard"
        );
        for upload in uploads {
            assert!(
                upload.lines().any(|line| line.trim() == "overwrite: true"),
                "{name} upload must set `overwrite: true`: {upload}"
            );
        }
    }
}

/// Scenario: A desktop publish retry rewrites its bounded desktop note instead
/// of leaving the previous attempt's signing and platform claims in the body.
#[test]
fn desktop_note_is_replaced_on_every_run() {
    let all = jobs(&workflow());
    let note = note_step(job(&all, "desktop-publish"));
    assert!(
        !note.lines().any(|line| line.contains("exit 0")),
        "the note step must not exit early when a note marker is present"
    );
    for line in [
        "MARKER=\"<!-- desktop-app -->\"",
        "END_MARKER=\"<!-- /desktop-app -->\"",
        // Issue #2833: the markers before the rename are still recognised, so
        // rewriting an earlier release's note replaces it.
        "OLD_MARKER=\"<!-- desktop-alpha -->\"",
        "OLD_END_MARKER=\"<!-- /desktop-alpha -->\"",
        "\"$OLD_MARKER\" \"$OLD_END_MARKER\" <<'SPLICE'",
        "printf \"%s\\n\" \"$MARKER\"",
        "printf \"\\n%s\\n\" \"$END_MARKER\"",
    ] {
        assert!(note.contains(line), "the note step must write `{line}`");
    }
}

/// Scenario: Removing an upload overwrite or restoring the marker's early
/// exit makes the corresponding release workflow guard fail.
#[test]
fn desktop_rerun_guards_reject_workflow_mutations() {
    let original = workflow();
    let sign = job(&jobs(&original), "desktop-sign").to_string();
    let sign_upload = steps(&sign)
        .into_iter()
        .find(|step| step.contains("actions/upload-artifact@"))
        .expect("desktop-sign upload");
    let without_overwrite = replace_once(&sign_upload, "          overwrite: true", "");
    let missing_overwrite = replace_once(&original, &sign_upload, &without_overwrite);
    WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = Some(missing_overwrite));
    let upload_failed =
        std::panic::catch_unwind(desktop_uploads_replace_artifacts_on_rerun).is_err();
    WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    assert!(
        upload_failed,
        "removing desktop-sign overwrite was accepted"
    );

    let early_exit = replace_once(
        &original,
        "          END_MARKER=\"<!-- /desktop-app -->\"",
        "          END_MARKER=\"<!-- /desktop-app -->\"\n          case *\"$MARKER\"*) exit 0 ;;",
    );
    WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = Some(early_exit));
    let note_failed = std::panic::catch_unwind(desktop_note_is_replaced_on_every_run).is_err();
    WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    assert!(note_failed, "restoring the marker early exit was accepted");
}

#[cfg(unix)]
fn desktop_note_splice_script() -> String {
    let all = jobs(&workflow());
    let step = named_step(
        job(&all, "desktop-publish"),
        "Note the desktop app and how it is signed in the release body",
    );
    let mut lines = step.lines().skip_while(|line| !line.contains("<<'SPLICE'"));
    assert!(
        lines.next().is_some(),
        "the desktop note has no SPLICE heredoc"
    );
    let body: Vec<&str> = lines.take_while(|line| line.trim() != "SPLICE").collect();
    assert!(!body.is_empty(), "the SPLICE heredoc is empty");
    let indent = body
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .expect("nonempty SPLICE heredoc");
    body.iter()
        .map(|line| &line[indent..])
        .collect::<Vec<_>>()
        .join("\n")
}

/// The release note's marker lines, and the pair it carried before issue #2833
/// renamed them, which the splice still recognises.
#[cfg(unix)]
const NOTE_START: &str = "<!-- desktop-app -->";
#[cfg(unix)]
const NOTE_END: &str = "<!-- /desktop-app -->";
#[cfg(unix)]
const OLD_NOTE_START: &str = "<!-- desktop-alpha -->";
#[cfg(unix)]
const OLD_NOTE_END: &str = "<!-- /desktop-alpha -->";

#[cfg(unix)]
fn run_desktop_note_splice(body: &str) -> (String, String) {
    use std::process::Command;
    let dir = tempfile::tempdir().expect("tempdir");
    let body_path = dir.path().join("body.md");
    let prefix_path = dir.path().join("prefix.md");
    let suffix_path = dir.path().join("suffix.md");
    let script_path = dir.path().join("splice.py");
    fs::write(&body_path, body).expect("write release body");
    fs::write(&script_path, desktop_note_splice_script()).expect("write extracted SPLICE");
    // The arguments in the order the workflow passes them: the current marker
    // pair, the two output paths, then the pair from before issue #2833.
    let output = Command::new("python3")
        .arg(&script_path)
        .arg(&body_path)
        .arg(NOTE_START)
        .arg(NOTE_END)
        .arg(&prefix_path)
        .arg(&suffix_path)
        .arg(OLD_NOTE_START)
        .arg(OLD_NOTE_END)
        .output()
        .expect("run SPLICE under python3");
    assert!(
        output.status.success(),
        "SPLICE exited {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    (
        fs::read_to_string(&prefix_path).expect("read SPLICE prefix"),
        fs::read_to_string(&suffix_path).expect("read SPLICE suffix"),
    )
}

/// Scenario: The release workflow's actual Python splice preserves changelog
/// text (including trailing spaces) and human suffixes (including indented code)
/// while replacing desktop notes, including one written with the markers from
/// before issue #2833. An inline quoted marker stays in the changelog, and a
/// second run preserves both sides byte for byte.
#[cfg(unix)]
#[test]
fn desktop_note_splice_replaces_old_notes_and_is_idempotent() {
    use std::process::Command;
    if Command::new("python3").arg("--version").output().is_err() {
        println!("SKIP: the desktop note splice test needs `python3` on PATH");
        return;
    }
    const START: &str = NOTE_START;
    const END: &str = NOTE_END;
    const OLD_START: &str = OLD_NOTE_START;
    const OLD_END: &str = OLD_NOTE_END;
    let changelog = "# Release notes\nA changelog entry with exact punctuation.";
    let suffix = "A human addendum with exact punctuation.";
    let quoted = "# Release notes\nThe changelog quotes `<!-- desktop-app -->` and `<!-- desktop-alpha -->` inline.";
    let spaced_prefix = "# Release notes\nA changelog line with trailing spaces.   ";
    let indented_suffix = "    command --flag\n    continued  ";
    let cases = [
        ("changelog only", changelog.to_string(), changelog, ""),
        (
            "legacy note",
            format!("{changelog}\n\n{START}\nold unsigned note"),
            changelog,
            "",
        ),
        (
            "bounded note with suffix",
            format!("{changelog}\n\n{START}\nold unsigned note\n{END}\n\n{suffix}\n"),
            changelog,
            suffix,
        ),
        (
            "indented suffix and spaced prefix",
            format!(
                "{spaced_prefix}\n \t\n{START}\nold unsigned note\n{END}\n \t\n\n{indented_suffix}\n \t\n"
            ),
            spaced_prefix,
            indented_suffix,
        ),
        ("inline quote", quoted.to_string(), quoted, ""),
        // Issue #2833: a note written before the markers were renamed is
        // replaced, not kept beside a second one.
        (
            "note with the old markers and a suffix",
            format!("{changelog}\n\n{OLD_START}\nold unsigned note\n{OLD_END}\n\n{suffix}\n"),
            changelog,
            suffix,
        ),
        (
            "old-marker note that runs to the end",
            format!("{changelog}\n\n{OLD_START}\nold unsigned note"),
            changelog,
            "",
        ),
        // An old pair's END does not close a current block, nor the reverse:
        // each block is closed by its own pair's END.
        (
            "old end line inside a current note",
            format!(
                "{changelog}\n\n{START}\nold unsigned note\n{OLD_END}\nold unsigned note\n{END}\n\n{suffix}\n"
            ),
            changelog,
            suffix,
        ),
    ];
    for (label, body, expected_prefix, expected_suffix) in cases {
        let (prefix, kept_suffix) = run_desktop_note_splice(&body);
        assert_eq!(
            (prefix.as_str(), kept_suffix.as_str()),
            (expected_prefix, expected_suffix),
            "{label}: surrounding text changed"
        );
        let mut rendered = format!("{prefix}\n\n{START}\nnew signed note\n{END}\n");
        if !kept_suffix.is_empty() {
            rendered.push_str(&format!("\n{kept_suffix}\n"));
        }
        assert_eq!(
            rendered.lines().filter(|line| *line == START).count(),
            1,
            "{label}: START line count"
        );
        assert_eq!(
            rendered.lines().filter(|line| *line == END).count(),
            1,
            "{label}: END line count"
        );
        assert!(
            !rendered.contains("old unsigned note"),
            "{label}: stale note"
        );
        assert!(
            !rendered
                .lines()
                .any(|line| line == OLD_START || line == OLD_END),
            "{label}: an old marker line survived"
        );
        let (again_prefix, again_suffix) = run_desktop_note_splice(&rendered);
        assert_eq!(again_prefix, prefix, "{label}: second run changed prefix");
        assert_eq!(
            again_suffix, kept_suffix,
            "{label}: second run changed suffix"
        );
    }
}

/// The release-body note is the installation instruction that travels with
/// each release's desktop bundles, and the only place that says how that
/// release's macOS build was signed. Two properties of it are load-bearing
/// enough to guard, and both were defects until PRD #757.
///
/// **A no-terminal route must exist wherever the terminal one does.** macOS
/// Sequoia removed the Control-click Gatekeeper bypass, so a note offering
/// only `xattr -dr com.apple.quarantine` leaves a user who will not run a
/// recursive command against `/Applications` with nothing at all -- and
/// teaches everyone else a habit that transfers to the next thing that asks
/// for it. Written as an implication rather than a presence check so it stays
/// correct in both directions: once the macOS bundle is signed and the `xattr`
/// line is deleted (PRD #757 Decision 10), this passes vacuously rather than
/// having to be edited in the same commit.
///
/// **The Linux asset must be addressed on its own terms.** The note used to
/// say the assets "are unsigned, so your OS will warn you", which is simply
/// false for the `.deb`: `dpkg` ships with per-package signature verification
/// disabled (`no-debsig`), so `dpkg -i` checks nothing and warns about
/// nothing. Naming `dpkg` is the cheapest observable proxy for "somebody
/// wrote a Linux sentence" -- a single sentence written for macOS cannot
/// satisfy it.
#[test]
fn the_desktop_note_does_not_leave_a_user_with_only_a_terminal_command() {
    let all = jobs(&workflow());
    let code = note_step(job(&all, "desktop-publish"));

    if code.contains("com.apple.quarantine") {
        assert!(
            code.contains("System Settings"),
            "the release note offers `xattr -dr com.apple.quarantine` as its \
             only macOS route. Control-clicking an app to bypass Gatekeeper no \
             longer works on macOS Sequoia and later, so the System Settings > \
             Privacy & Security > Open Anyway route has to be there too -- \
             otherwise a user unwilling to run a recursive command against \
             /Applications is given nothing. PRD #757 Decision 3."
        );
    }

    assert!(
        code.contains("dpkg"),
        "the release note says nothing specific about the `.deb`. It used to \
         cover it with a sentence written for macOS -- \"unsigned, so your OS \
         will warn you\" -- and that clause is false for Linux: `dpkg` ships \
         with `no-debsig`, so `dpkg -i` verifies no package signature and \
         issues no warning. PRD #757 Decisions 3 and 7."
    );
}

/// The note has to establish that a download is genuine BEFORE it tells anyone
/// how to get past Gatekeeper, because the bundles are unsigned and provenance
/// is the only thing that says where the file came from. Read top-down, the
/// note used to hand over both override routes first, so a reader had
/// bypassed the protection before reaching the check that would justify it
/// (#1153). Nothing about the text changes when the order does, which is why
/// a presence check cannot hold this.
///
/// The command also has to prove what the note says it proves. `--repo` pins
/// the repository but not the workflow, so an attestation from ANY workflow
/// in it passes; only `--signer-workflow` makes "produced by this repository's
/// release workflow" true. Measured on v0.41.0's `.dmg` and `.deb`: exit 0
/// naming `release.yml`, exit 1 naming `ci.yml`.
#[test]
fn the_desktop_note_verifies_provenance_before_it_overrides_gatekeeper() {
    let all = jobs(&workflow());
    let code = note_step(job(&all, "desktop-publish"));

    let verify = code.find("gh attestation verify").unwrap_or_else(|| {
        panic!("the release note no longer carries a `gh attestation verify` command:\n{code}")
    });
    // Up to the `printf` escape that ends the rendered line, so a flag
    // elsewhere in the same format string cannot satisfy the check.
    let command = code[verify..].split("\\n").next().unwrap_or_default();
    assert!(
        command.contains("--signer-workflow") && command.contains("/.github/workflows/release.yml"),
        "the release note's verify command does not pin the signing workflow: \
         `{command}`. `--repo` alone accepts an attestation from any workflow in \
         the repository, while the note tells the user it proves the file came \
         from the release workflow. #1153."
    );
    for route in ["System Settings", "com.apple.quarantine"] {
        if let Some(at) = code.find(route) {
            assert!(
                verify < at,
                "the release note offers the `{route}` Gatekeeper override before \
                 the `gh attestation verify` command. The bundles are unsigned, so \
                 verifying provenance is the prerequisite for overriding the \
                 warning, and a reader following the note top-down must reach it \
                 first. #1153."
            );
        }
    }
}

/// The code portion of `line` -- everything before an unquoted `#` that opens a
/// trailing shell comment. A whole-line comment reduces to its indentation.
///
/// Both predicates below run through this, and neither is safe without it. The
/// steps in `desktop-publish` now carry prose *about* the absence of a checkout
/// and about `--repo`, so a comment can satisfy either check by talking about
/// it -- and for `checks_out` that failure is silent in the worst direction: a
/// trailing `# no actions/checkout here` would make the guard skip the job.
///
/// Quote-aware, because `printf "…#…"` opens no comment, and word-aware,
/// because a `#` mid-word does not either. Deliberately no more than that: it
/// does not understand backslash escapes or here-documents, and does not need
/// to, since its only job is to keep a `#`-commented mention from being read as
/// code. Erring toward treating text as code is the safe direction, since code
/// is what gets checked.
fn code_before_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => {
                return &line[..i];
            }
            _ => {}
        }
    }
    line
}

/// Does this job block carry an `actions/checkout` step?
fn checks_out(block: &str) -> bool {
    block
        .lines()
        .map(code_before_comment)
        .any(|l| l.contains("uses: actions/checkout"))
}

/// Does this command name a repository through a well-formed repo flag?
///
/// Token-precise rather than a `contains("--repo")`, per Greptile's P2 on
/// PR #853, which added this. A substring test also accepts `--repository` and a bare
/// trailing `--repo` with no value -- both of which `gh` itself rejects, as an
/// unknown flag and a missing argument respectively -- so it would pass
/// commands that still cannot run, which is the one thing this guard exists to
/// stop. `-R` is accepted because it is the same flag, and rejecting it would
/// fail a correct command.
fn names_a_repository(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    words.iter().enumerate().any(|(i, word)| {
        if let Some(value) = word.strip_prefix("--repo=") {
            return !value.is_empty();
        }
        if *word == "--repo" || *word == "-R" {
            // The value must be there and must not be the next flag.
            return words.get(i + 1).is_some_and(|v| !v.starts_with('-'));
        }
        false
    })
}

/// The `gh`-invoking lines of a job block, each already reduced to its code
/// portion by [`code_before_comment`] -- so a `gh` named only inside a comment
/// is not an invocation, and the `--repo` checked below is one actually passed.
///
/// Matched on a `gh` *token* -- the two characters preceded by something that
/// cannot continue an identifier, and followed by whitespace -- and not on the
/// bare substring, which is everywhere in ordinary English (`through`, `high`,
/// `right`) and in this file's own `github.token` / `GH_TOKEN` bindings. A
/// sweep that drowns in noise gets abandoned, which buys as much as not
/// sweeping.
///
/// `/` and `.` are deliberately NOT in that set, so a path-qualified
/// `/usr/bin/gh release upload` is matched too. Erring toward over-matching is
/// the safe direction here: a false positive asks for a `--repo` that does no
/// harm, while a miss is the silent broken release this exists to prevent.
///
/// Deliberately line-oriented, so it sees `$(gh release view …)` and
/// `… | gh release edit …` as invocations. It cannot see one split across a
/// backslash continuation; nothing in `release.yml` writes one, and the
/// non-vacuity assertion below is what notices if that changes.
fn gh_invocations(block: &str) -> Vec<&str> {
    block
        .lines()
        .map(code_before_comment)
        .filter(|l| {
            l.match_indices("gh").any(|(i, _)| {
                let boundary_before = l[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !(c.is_alphanumeric() || "_-".contains(c)));
                let arguments_after = l[i + 2..].chars().next().is_some_and(char::is_whitespace);
                boundary_before && arguments_after
            })
        })
        .collect()
}

/// Issue #852: `desktop-publish` is the one job in this file with no
/// `actions/checkout` -- it downloads artifacts and calls the API, so it needs
/// no source tree -- and none of its three `gh` calls passed `--repo`. `gh`
/// then falls back to inspecting git for its target repository, finds none, and
/// dies with `failed to run git: fatal: not a git repository`. Every release
/// that reached the job failed inside it, so on every tag carrying these jobs
/// the desktop alpha bundles were built correctly and then never attached, and
/// the release-body note the two later calls append was never appended either.
///
/// Asserted over every `gh` call in every checkout-less job rather than over
/// the three lines that were wrong, and that generality is the point: the
/// steps run under the default `bash -e`, so the first failure aborts the job
/// and the other two calls were *latent*. A check pinned to the call named in
/// the failure log would have been satisfied by a fix that merely relocated the
/// failure to the next call. Stated as a property it also covers the next job
/// added without a checkout, which is how this one arrived.
///
/// Either remedy satisfies it, matching the two the issue offers: a `--repo` on
/// each call, or a checkout for the job. This does not pin which.
///
/// **Scoped to `release.yml`**, which is this module's file and the workflow
/// that never runs on a pull request -- so a static assertion is the only thing
/// that can catch this at all. It is *not* a claim about the other workflows,
/// and does not generalise to them as written: `ci.yml`'s `changes` job reaches
/// the API as `gh api repos/$REPO/…`, carrying its repository in the request
/// path rather than in a flag, and the `*.lock.yml` files are generated.
#[test]
fn gh_calls_in_checkoutless_jobs_name_their_repository() {
    let all = jobs(&workflow());

    for (name, block) in &all {
        if checks_out(block) {
            continue;
        }
        for call in gh_invocations(block) {
            assert!(
                names_a_repository(call),
                "`{name}` has no `actions/checkout` step, so its workspace \
                 holds no git repository for `gh` to infer a target from -- and \
                 this call names none either (shown as parsed, with any \
                 trailing comment removed):\n\n    {}\n\n\
                 It will fail with `failed to run git: fatal: not a git \
                 repository`. That is issue #852: from PRD #740 onward every \
                 release built the desktop bundles and then failed to attach \
                 them, because all three `gh` calls in `desktop-publish` were \
                 missing this flag. Fix it either way -- add `--repo \"$REPO\"` \
                 with `REPO: ${{{{ github.repository }}}}` in the step's \
                 `env:`, or give the job a SHA-pinned `actions/checkout` -- but \
                 note the flag must carry a VALUE and be real code: \
                 `--repository`, a bare `--repo`, and a `--repo` inside a \
                 comment are all rejected here because `gh` rejects them too -- \
                 fix it here, because `release.yml` fires only on a tag and \
                 nothing in CI will tell you. By the time this is observable a \
                 release has already gone out without its assets.",
                call.trim()
            );
        }
    }

    // Non-vacuity. A guard that passes because it matched nothing is not a
    // guard, and this one is one `gh`-token predicate away from matching
    // nothing. `desktop-publish` is the only job in the file that reaches the
    // API through the CLI, and it does so on three separate lines; counted
    // regardless of whether the job checks out, so this stays live under either
    // remedy above.
    let publish_lines = gh_invocations(job(&all, "desktop-publish")).len();
    assert!(
        publish_lines >= 3,
        "expected `desktop-publish` to still hold the three `gh` invocation \
         LINES that issue #852 was about, matched {publish_lines}. Lines, not \
         calls -- two invocations sharing a line would count once -- and a \
         lower bound rather than a pin on the step layout: if a call was \
         deliberately removed, lower it in the same commit. If all three are \
         still there, the `gh` token match above has stopped seeing them -- \
         perhaps a call is now split across a line continuation -- and the loop \
         it feeds has become a no-op that passes on nothing."
    );
}

// ---------------------------------------------------------------------------
// Issue #1219: the release body is clamped to GitHub's 125,000-character cap.
// ---------------------------------------------------------------------------
//
// v0.41.1 shipped 131,299 characters of notes. GitHub silently truncated the
// body to exactly 125,000, ending mid-sentence, and then rejected
// `desktop-publish`'s append with `HTTP 422: body is too long` -- so the .dmg
// and .deb went out with no Gatekeeper instructions and no provenance command.
// `prepare` now clamps the body itself, on an entry boundary, reserving room
// for the note that job appends afterwards.
//
// Nothing else covers this. `release.yml` fires only on a tag, so the clamp
// runs in no PR and its first execution is a real release -- the same argument
// this module's header makes for the wiring assertions, and the reason
// Greptile asked for coverage on PR #1221. These tests close that by lifting
// the heredoc out of the workflow and running it, which is exactly what
// `junit_strip` does with `scripts/junit-strip-output.py` (CLAUDE.md rule 5
// names it as an accepted exception, on the same ground: the safety property
// is a runtime assertion and nothing else).

/// The Python source inside `prepare`'s `<<'CLAMP'` heredoc, dedented so it
/// can be fed to an interpreter.
///
/// Extracted rather than duplicated. A copy of the script in this file would
/// pass forever while the workflow's own copy rotted, which is the failure
/// mode a linkage check exists to prevent.
fn clamp_script() -> String {
    let text = workflow();
    let mut lines = text.lines().skip_while(|l| !l.contains("<<'CLAMP'"));
    assert!(
        lines.next().is_some(),
        "`prepare` no longer contains a `<<'CLAMP'` heredoc. If the clamp moved \
         or was replaced, move these tests with it -- do not delete them: the \
         125,000-character cap is still there and still silent."
    );
    let body: Vec<&str> = lines.take_while(|l| l.trim() != "CLAMP").collect();
    assert!(!body.is_empty(), "the CLAMP heredoc is empty");
    let indent = body
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .expect("the heredoc has at least one non-blank line");
    body.iter()
        .map(|l| if l.len() >= indent { &l[indent..] } else { "" })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Run the extracted clamp over `body`, returning what it left on disk.
///
/// `None` means `python3` is absent and the caller should print `SKIP:` and
/// return, matching `junit_strip`.
fn run_clamp(body: &str) -> Option<String> {
    use std::process::Command;
    Command::new("python3").arg("--version").output().ok()?;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("release-body.md");
    fs::write(&path, body).expect("write body");
    let script = dir.path().join("clamp.py");
    fs::write(&script, clamp_script()).expect("write script");
    let out = Command::new("python3")
        .arg(&script)
        .arg(&path)
        .output()
        .expect("run the clamp");
    assert!(
        out.status.success(),
        "the clamp exited {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    // Normalize CRLF, because on Windows we would otherwise be measuring the
    // TEST HARNESS rather than the clamp. Python's text mode translates each
    // `\n` it writes into `\r\n` there, so the readback carries one extra
    // character per line -- 562 of them on the dense fixture, which is what
    // turned `build-windows` red on the first push of this PR with
    // `clamped body is 122562 chars, over the 122000 budget`.
    //
    // The clamp itself was correct and the number it enforces is the right
    // one: `prepare` runs on `ubuntu-latest`, Python writes LF there with no
    // translation, and the artifact travels to `finalize` byte for byte -- so
    // the length GitHub applies its 125,000-character cap to is the LF length,
    // which is exactly what the clamp counted. Measuring the CRLF form would
    // assert against a body that is never published.
    //
    // Normalizing rather than gating the test on `cfg(unix)`: every other
    // assertion here (entries kept whole, the giant entry dropped, the pointer
    // appended) is platform-independent and worth running everywhere. This
    // crate already treats CRLF as a known Windows hazard rather than a reason
    // to skip -- see `skill_frontmatter`'s `a_crlf_checkout_parses_the_same_as_lf`.
    Some(
        fs::read_to_string(&path)
            .expect("read back")
            .replace("\r\n", "\n"),
    )
}

/// The two constants the clamp is parameterised by, read from its own source
/// so a test can never assert against a number the workflow has since changed.
fn clamp_limits() -> (usize, usize) {
    let script = clamp_script();
    let line = script
        .lines()
        .find(|l| l.starts_with("LIMIT, RESERVE ="))
        .expect("the clamp declares `LIMIT, RESERVE = ...`");
    let mut nums = line
        .split('=')
        .nth(1)
        .expect("an assignment")
        .split(',')
        .map(|n| n.trim().parse::<usize>().expect("an integer"));
    (nums.next().unwrap(), nums.next().unwrap())
}

/// A body of `entries` changelog entries, each spanning several physical
/// lines, in the shape `assemble-changelog.sh` actually produces.
///
/// The multi-line entry is the whole point: a clamp that cut on `\n` would
/// land *inside* one of these and publish half of it, which is the defect
/// [`an_oversized_body_is_cut_between_entries_never_inside_one`] exists to
/// catch. CLAUDE.md rule 10 means real entries are long unwrapped single
/// lines with continuations, so this mirrors that rather than a wrapped
/// paragraph.
fn synthetic_body(entries: usize) -> String {
    let mut s = String::from("## What's changed\n\n");
    for i in 0..entries {
        s.push_str(&format!(
            "- **entry-{i:04}-open** {}\n  continuation one for entry {i:04}\n  \
             continuation two for entry {i:04} entry-{i:04}-close\n",
            "padding ".repeat(60)
        ));
    }
    s
}

/// A body whose entry boundaries are SPARSE: three ordinary entries, then one
/// enormous entry whose continuation lines run past the budget on their own.
///
/// This is the shape that exposes the bug, and a dense fixture does not --
/// found by mutation-testing this very file. With entries packed every few
/// hundred characters, `rfind("\n- **")` always lands close to the budget, so
/// the sparse branch is never taken and a test built on that fixture passes
/// against the broken clamp as happily as against the fixed one. Here the last
/// boundary sits a few hundred characters into a ~130,000-character body, which
/// is precisely when the old code abandoned it for `rfind("\n")` and cut
/// through the middle of the giant entry.
///
/// Not a contrived shape, either: one release note carrying a long rationale --
/// which CLAUDE.md rule 10 writes as a single unwrapped line -- produces it.
fn synthetic_sparse_body(limit: usize) -> String {
    let mut s = String::from("## What's changed\n\n");
    for i in 0..3 {
        s.push_str(&format!(
            "- **entry-{i:04}-open** short one\n  continuation entry-{i:04}-close\n"
        ));
    }
    s.push_str("- **entry-9999-open** the entry that dwarfs the budget\n");
    while s.chars().count() < limit + 5_000 {
        s.push_str("  a continuation line inside the giant entry, nowhere near its end\n");
    }
    s.push_str("  entry-9999-close\n");
    s
}

/// Every `- **` entry the clamp keeps must be kept WHOLE.
///
/// This is the finding Greptile raised on PR #1221, and it was real: the first
/// implementation dropped to `rfind("\n")` whenever the last entry boundary
/// fell in the first half of the budget, on the theory that an early boundary
/// wasted room. An entry spans several lines, so that cut landed inside one --
/// reintroducing the mid-sentence truncation the clamp was written to prevent,
/// committed by us rather than by GitHub.
///
/// The assertion is over the *pairing*: an entry contributes an `-open` marker
/// and, three lines later, a `-close` one. Counting them separately is what
/// makes a split detectable at all -- a length check passes just as happily on
/// a body cut through the middle of an entry.
#[test]
fn an_oversized_body_is_cut_between_entries_never_inside_one() {
    let (limit, reserve) = clamp_limits();
    // Sized so the cut lands mid-entry unless the clamp seeks a boundary.
    let body = synthetic_body(400);
    assert!(
        body.chars().count() > limit,
        "the fixture must exceed the cap to exercise the clamp"
    );
    let Some(out) = run_clamp(&body) else {
        eprintln!("SKIP: the release-body clamp test needs `python3` on PATH");
        return;
    };

    assert!(
        out.chars().count() <= limit - reserve,
        "clamped body is {} chars, over the {} budget",
        out.chars().count(),
        limit - reserve
    );
    let opened = out.matches("-open**").count();
    let closed = out.matches("-close").count();
    assert_eq!(
        opened, closed,
        "the clamp cut INSIDE an entry: {opened} entries start in the output \
         but {closed} finish. The cut must land on a `\\n- **` boundary, so \
         that every entry published is published whole."
    );
    assert!(opened > 0, "the clamp kept no entries at all");
    assert!(
        out.contains("CHANGELOG.md"),
        "a truncated body must point at the full text"
    );
}

/// A body that already fits is left byte-identical.
///
/// The clamp runs on every release, almost all of which are far under the cap,
/// so the common path is the one where it must do nothing -- no pointer
/// appended, no trailing whitespace stripped, no entry dropped.
#[test]
fn a_body_under_the_cap_is_left_exactly_as_it_was() {
    let body = synthetic_body(3);
    let Some(out) = run_clamp(&body) else {
        eprintln!("SKIP: the release-body clamp test needs `python3` on PATH");
        return;
    };
    assert_eq!(
        out, body,
        "the clamp modified a body that was already under the cap"
    );
}

/// `RESERVE` must cover the note `desktop-publish` appends after the release
/// exists.
///
/// This is the half of v0.41.1 that actually cost users something: the body
/// was already at the cap, so the append was rejected with `HTTP 422` and the
/// desktop bundles shipped with no install instructions and no
/// `gh attestation verify` command. Clamping to the cap alone would not have
/// prevented that -- only clamping to the cap *minus room for this note* does.
///
/// The two live in different jobs with nothing between them, which is exactly
/// the shape this module exists to guard: the note is prose and will be edited
/// again, and there is no reason its author would think to look at a Python
/// constant in `prepare`.
///
/// Measured over the raw `printf` arguments, which OVERSTATES the rendered
/// length (`\n` is two characters here and one on the wire, `\`` is two and
/// one), so the check errs toward demanding more headroom than is strictly
/// needed. It is a floor, not an equality.
#[test]
fn the_reserve_covers_the_note_desktop_publish_appends() {
    let all = jobs(&workflow());
    let note = note_step(job(&all, "desktop-publish"));
    let printed: usize = note
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("printf"))
        .map(str::len)
        .sum();
    assert!(
        printed > 0,
        "found no `printf` lines in the desktop-note step"
    );

    let (_, reserve) = clamp_limits();
    assert!(
        reserve >= printed,
        "`desktop-publish`'s desktop note is ~{printed} characters but `prepare` \
         reserves only {reserve} for it. A clamped release body would be \
         accepted and the note that follows it rejected with `HTTP 422: body \
         is too long` -- the v0.41.1 failure exactly. Raise RESERVE in the \
         CLAMP heredoc in `.github/workflows/release.yml`."
    );
}

/// The sparse case, which is the one Greptile actually reported.
///
/// When no entry boundary falls in the latter part of the budget, the clamp
/// must still cut at the boundary it *did* find, however early -- keeping less
/// rather than publishing a fragment. The old code preferred a whole physical
/// line here, which is not a unit of anything: entries span several lines, so
/// that cut landed inside one.
///
/// [`an_oversized_body_is_cut_between_entries_never_inside_one`] does NOT
/// cover this. Its fixture is dense, so the branch below is never reached and
/// the broken clamp passes it. Keep both.
#[test]
fn a_sparse_body_is_cut_at_the_early_boundary_not_at_a_line() {
    let (limit, _) = clamp_limits();
    let body = synthetic_sparse_body(limit);
    let Some(out) = run_clamp(&body) else {
        eprintln!("SKIP: the release-body clamp test needs `python3` on PATH");
        return;
    };

    let opened = out.matches("-open**").count();
    let closed = out.matches("-close").count();
    assert_eq!(
        opened, closed,
        "the clamp cut INSIDE an entry when boundaries were sparse: {opened} \
         entries start in the output but {closed} finish. Cutting at the last \
         `\\n- **` however early it falls keeps less text; cutting at an \
         arbitrary `\\n` publishes half an entry. Keep less."
    );
    assert!(
        !out.contains("entry-9999-open"),
        "the giant entry was opened but cannot be finished -- it must be \
         dropped whole, not truncated"
    );
    assert!(opened > 0, "the clamp kept no entries at all");
}

/// A body with no newline at all still gets clamped, rather than losing one
/// character and being published over the cap.
///
/// `rfind` returns -1 on no match, and `src[:-1]` is not a clamp: it drops a
/// single character and reports success. Measured on the unguarded version, a
/// 131,299-character body came back **131,311** -- longer than it started,
/// because the appended pointer outweighs the removed character -- whereupon
/// GitHub truncates it silently and the clamp has caused the exact failure it
/// exists to prevent, having printed a reassuring line on the way.
///
/// `assemble-changelog.sh` does not produce such a body. That is not the
/// point: this whole step exists because the cap was reached by a release
/// nobody predicted, and a guard whose own failure mode is silent is worse
/// than no guard.
#[test]
fn a_body_with_no_line_breaks_is_still_clamped() {
    let (limit, reserve) = clamp_limits();
    let body = "x".repeat(limit + 6_000);
    let Some(out) = run_clamp(&body) else {
        eprintln!("SKIP: the release-body clamp test needs `python3` on PATH");
        return;
    };
    assert!(
        out.chars().count() <= limit - reserve,
        "a body with no newline came back {} chars, over the {} budget -- the \
         `rfind` miss fell through to a negative index instead of clamping",
        out.chars().count(),
        limit - reserve
    );
    assert!(
        out.chars().count() < body.chars().count(),
        "the clamp returned a body no shorter than it received"
    );
}

/// The step blocks of a job, split on the `      - ` step markers.
///
/// Comments written *above* a step belong to the preceding step's block, since
/// the `- ` line is what opens a new one. That is harmless for the callers
/// below, which read only `uses:`/`name:`/`path:` code lines -- but it is worth
/// knowing before writing a check here that greps a step for prose.
fn steps(block: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current: Option<Vec<String>> = None;
    for line in block.lines() {
        if line.starts_with("      - ") {
            if let Some(body) = current.take() {
                out.push(body.join("\n"));
            }
            current = Some(vec![line.to_string()]);
            continue;
        }
        if let Some(body) = current.as_mut() {
            body.push(line.to_string());
        }
    }
    if let Some(body) = current.take() {
        out.push(body.join("\n"));
    }
    out
}

/// The code lines of `step`, with trailing shell comments removed.
fn step_code(step: &str) -> String {
    step.lines()
        .map(code_before_comment)
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `name:` of the `actions/upload-artifact` step in `block` whose `path:`
/// is exactly `path`, together with whether it declares
/// `if-no-files-found: error`.
///
/// Keyed on the PATH rather than on the artifact name, so the name itself stays
/// an output of the check rather than an input to it. That is the whole point:
/// the assertions below then compare the producer's chosen name against the
/// consumer's, and a rename done in one place and not the other fails instead
/// of passing twice over a hardcoded literal.
fn uploaded_as(block: &str, path: &str) -> Option<(String, bool)> {
    steps(block).into_iter().find_map(|step| {
        let code = step_code(&step);
        if !code.contains("actions/upload-artifact@") {
            return None;
        }
        // A single `path:` value, or one line of a `path: |` list.
        if !code
            .lines()
            .any(|l| l.trim() == format!("path: {path}") || l.trim() == path)
        {
            return None;
        }
        let name = code
            .lines()
            .find_map(|l| l.trim().strip_prefix("name: ").map(str::to_string))?;
        let strict = code.lines().any(|l| l.trim() == "if-no-files-found: error");
        Some((name, strict))
    })
}

/// Whether `block` has an `actions/download-artifact` step pulling exactly the
/// artifact `name` (as `name:`, not as a `pattern:`).
fn downloads_artifact(block: &str, name: &str) -> bool {
    steps(block).iter().any(|step| {
        let code = step_code(step);
        code.contains("actions/download-artifact@")
            && code.lines().any(|l| l.trim() == format!("name: {name}"))
    })
}

/// Issue #1152: a full release published eight assets and the subject
/// collection used to match six of them. The two it missed were the checksum
/// manifests -- which is the worst pair to miss, because a manifest is a list
/// of hashes a user leans on to validate everything else, so an unattested one
/// is precisely the file worth swapping.
///
/// **Neither manifest is reachable from `attest` by default, and that is what
/// this guards.** `checksums.txt` is written inside `finalize` and
/// `checksums-desktop.txt` and `checksums-desktop-alpha.txt` inside
/// `desktop-publish`; `attest` has no
/// checkout and neither generates them, so each has to travel as an artifact of
/// its own. The obvious-looking alternative -- re-running `shasum` in `attest`
/// -- is the one outcome that must not happen: it would mint provenance over
/// bytes that are very probably identical to the published ones and provably
/// nothing, and an attestation over a file that differs from the published one
/// is worse than no attestation at all. So the absence of `shasum` from this
/// job is asserted too.
///
/// Nothing else can catch a regression here. `release.yml` fires only on a tag,
/// never on a pull request, and a dropped subject is invisible in the run: the
/// action succeeds over whatever list it is handed. The symptom is a `404` from
/// `gh attestation verify`, weeks later, on a release that has already shipped.
#[test]
fn both_checksum_manifests_are_attested_subjects() {
    let all = jobs(&workflow());
    let attest = job(&all, "attest");
    // Comments stripped for both substring checks below, so a comment ABOUT the
    // wiring cannot stand in for the wiring -- the same reason `note_step`'s
    // callers strip them. The attest job is full of prose naming these files.
    let attest_code = step_code(attest);

    let cases = [
        ("finalize", "dist/checksums.txt"),
        ("desktop-publish", "dist-desktop/checksums-desktop.txt"),
        // Issue #2833: the manifest of the copies under the names installs from
        // before the rename look for. Its bytes differ from the current one's
        // (it lists other names), so it needs an attestation of its own.
        (
            "desktop-publish",
            "dist-desktop/checksums-desktop-alpha.txt",
        ),
    ];

    for (producer, path) in cases {
        let (artifact, strict) = uploaded_as(job(&all, producer), path).unwrap_or_else(|| {
            panic!(
                "`{producer}` no longer uploads `{path}` as an artifact. It is written in that \
                 job and published from there, and `attest` has no checkout -- so without this \
                 hand-off the manifest is unreachable from the job that attests, and the only \
                 way to attest it would be to regenerate it, which attests bytes the release \
                 does not carry. #1152."
            )
        });

        // The two `pattern:` downloads that already exist would sweep a
        // carelessly named manifest artifact into a directory it must not reach:
        // `dot-agent-deck-*` is what `finalize` selects on and feeds to
        // `task checksums`' own `shasum -a 256 dot-agent-deck-*`, and
        // `desktop-bundle-*` is what `desktop-publish` re-uploads wholesale with
        // `gh release upload dist-desktop/*`.
        for reserved in ["dot-agent-deck-", "desktop-bundle-"] {
            assert!(
                !artifact.starts_with(reserved),
                "`{producer}` uploads `{path}` as artifact `{artifact}`, which matches the \
                 `{reserved}*` download pattern already in this workflow. A re-run of that job \
                 alone would then pull a previous attempt's manifest back into its own working \
                 directory. Same rule as `desktop-bundle`'s artifact name."
            );
        }

        assert!(
            strict,
            "`{producer}`'s upload of `{path}` does not declare `if-no-files-found: error`. \
             Without it a missing manifest produces a warning and no artifact, and for the \
             desktop half -- whose download in `attest` is deliberately tolerated -- that is a \
             silently unattested asset rather than a failed release."
        );

        assert!(
            downloads_artifact(attest, &artifact),
            "`attest` does not download the `{artifact}` artifact that `{producer}` uploads. The \
             producer and the consumer have to name the same artifact; renaming one alone drops \
             `{path}` from the subject list without failing anything."
        );

        // Deliberately NOT a `contains(path)` check on the job. That is what
        // this test carried on its first push, and Greptile was right to call
        // it: `dist/checksums.txt` also appears in the collector's own
        // `[ ! -f ... ]` guard, so deleting the line that appends it to
        // `subjects` left the substring in place and the assertion green while
        // the asset silently stopped being attested. Whether a path reaches the
        // EMITTED list is a question about what the script does, so it is
        // answered by running the script -- see the four tests below.
    }

    assert!(
        !attest_code.contains("shasum"),
        "`attest` runs `shasum`. The manifests must travel from the jobs that published them, \
         not be regenerated here: an attestation over a file that differs from the published one \
         is worse than none, and a second `shasum` run in a different job is a claim about bytes \
         nobody checked. #1152."
    );
}

/// The index of the first step in `steps` whose code (comments stripped)
/// satisfies `pred`, or a panic naming `what` when none does.
fn step_index(steps: &[String], what: &str, pred: impl Fn(&str) -> bool) -> usize {
    steps
        .iter()
        .position(|s| pred(&step_code(s)))
        .unwrap_or_else(|| panic!("no step {what}"))
}

/// Each manifest's artifact upload sits IMMEDIATELY after the step that
/// publishes it, and in `finalize` before the steps that write more files into
/// `dist/`.
///
/// This is what makes "the attested bytes are the published bytes" true, and
/// [`both_checksum_manifests_are_attested_subjects`] cannot see it: that test
/// pins WHICH artifact carries each manifest, not WHEN it is uploaded. Both of
/// these edits would leave it green while attesting a file the release may not
/// carry:
///
/// - moving the upload above the publish step, so a step inserted between the
///   two could rewrite the manifest after it travelled and before it shipped;
/// - moving `finalize`'s upload below `task homebrew-formula` /
///   `task scoop-manifest`, which write `dist/<name>.rb` and `dist/<name>.json`
///   into the directory the manifest lives in.
///
/// Asserted as adjacency rather than mere precedence, because the property the
/// upload steps' comments claim is "nothing between the publish and the
/// upload", and precedence alone would let a writer slip in between.
#[test]
fn manifest_uploads_directly_follow_the_steps_that_publish_them() {
    let all = jobs(&workflow());

    let finalize = steps(job(&all, "finalize"));
    let generate = step_index(&finalize, "runs `task checksums`", |c| {
        c.contains("run: task checksums")
    });
    let publish = step_index(&finalize, "creates the GitHub release", |c| {
        c.contains("softprops/action-gh-release@")
    });
    let upload = step_index(&finalize, "uploads `dist/checksums.txt`", |c| {
        c.contains("actions/upload-artifact@")
            && c.lines().any(|l| l.trim() == "path: dist/checksums.txt")
    });
    assert!(
        generate < publish,
        "`finalize` publishes the release before `task checksums` has written the manifest"
    );
    assert_eq!(
        upload,
        publish + 1,
        "`finalize`'s `release-checksums` upload is no longer the step directly after the \
         release step (upload at {upload}, release at {publish}). What travels to `attest` must \
         be the file the release carried, with nothing in between able to rewrite it. #1152."
    );
    // The Homebrew steps that wrote `dist/<name>.rb` after this upload moved
    // to release-publish.yml (issue #2878); nothing after it may write into
    // `dist/` again unnoticed.
    for later in &finalize[upload + 1..] {
        assert!(
            !step_code(later).contains("dist"),
            "a `finalize` step after the `release-checksums` upload touches `dist/`: {later}. #1152."
        );
    }

    let desktop = steps(job(&all, "desktop-publish"));
    let publish = step_index(&desktop, "runs `gh release upload`", |c| {
        c.contains("gh release upload")
    });
    for manifest in ["checksums-desktop.txt", "checksums-desktop-alpha.txt"] {
        let generate = step_index(&desktop, &format!("writes `{manifest}`"), |c| {
            c.contains(&format!("> {manifest}"))
        });
        assert!(
            generate < publish,
            "`desktop-publish` uploads the release assets before `{manifest}` is written"
        );
    }
    let upload = step_index(
        &desktop,
        "uploads both desktop manifests in one artifact",
        |c| {
            c.contains("actions/upload-artifact@")
                && c.lines()
                    .any(|l| l.trim() == "dist-desktop/checksums-desktop.txt")
                && c.lines()
                    .any(|l| l.trim() == "dist-desktop/checksums-desktop-alpha.txt")
        },
    );
    let note = step_index(&desktop, "appends the desktop note", |c| {
        c.contains("gh release edit")
    });
    assert_eq!(
        upload,
        publish + 1,
        "`desktop-publish`'s `release-checksums-desktop` upload is no longer the step directly \
         after `gh release upload` (upload at {upload}, release upload at {publish}). #1152."
    );
    assert!(
        upload < note,
        "`desktop-publish` appends the note claiming the manifest carries provenance before it \
         hands the manifest to `attest`. `attest` refuses a missing manifest exactly when this job \
         succeeded, which is only sound if the artifact exists whenever the claim does. #1152."
    );
}

/// The shell body of `attest`'s "Collect the subjects to attest" step.
///
/// Extracted the way [`clamp_script`] extracts the release-body clamp, and for
/// the same reason: the thing worth asserting about this step is what it *does*
/// with a given set of files on disk, and no substring check over its source
/// can answer that. Greptile's P2 on #1227 is the worked example — the path a
/// subject must reach the emitted list by also appears in the guard that checks
/// the file exists, so a check for the path passes with the append deleted.
fn subjects_script() -> String {
    let all = jobs(&workflow());
    let step = steps(job(&all, "attest"))
        .into_iter()
        // The step HEADER carries the name, so the line reads
        // `- name: Collect the subjects to attest` once trimmed -- matching on
        // the bare `name:` form finds nothing.
        .find(|s| {
            s.lines()
                .any(|l| l.trim() == "- name: Collect the subjects to attest")
        })
        .expect("`attest` has a `Collect the subjects to attest` step");
    let mut lines = step.lines().skip_while(|l| l.trim() != "run: |");
    lines.next().expect("the step has a `run: |` block");
    let body: Vec<&str> = lines.collect();
    assert!(!body.is_empty(), "the collect step's `run:` block is empty");
    let indent = body
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .expect("the block has at least one non-blank line");
    body.iter()
        .map(|l| if l.len() >= indent { &l[indent..] } else { "" })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What [`run_subjects`] observed: whether the collector succeeded, the
/// subject list it wrote to `GITHUB_OUTPUT`, and its stdout/stderr for when an
/// assertion needs to say more than pass or fail.
struct SubjectsRun {
    ok: bool,
    subjects: Vec<String>,
    stdout: String,
    stderr: String,
}

impl SubjectsRun {
    /// A one-line-per-stream dump for a panic message, so a failure on a box
    /// nobody can reproduce locally (this suite's own reason for existing —
    /// see [`run_subjects`]'s doc comment) still says what actually happened
    /// rather than just that it did.
    fn diagnostics(&self) -> String {
        format!(
            "exit ok: {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            self.ok, self.stdout, self.stderr
        )
    }
}

/// What the collector does when `dist/` and `dist-desktop/` hold exactly
/// `files` and `desktop-publish` reported `desktop_result`.
///
/// Returns the exit status and the subject list it wrote to `GITHUB_OUTPUT` —
/// the actual list handed to `actions/attest-build-provenance`, parsed out of
/// the `paths<<SUBJECTS_EOF` heredoc rather than inferred. `None` means `bash`
/// is absent and the caller should print `SKIP:` and return, the same tolerance
/// `verify_pr_stream` and `junit_strip` take.
///
/// The `GITHUB_OUTPUT` path is normalised to forward slashes before being
/// handed to bash as an environment value. On a native Windows runner
/// `tempfile::tempdir()` returns a backslash path, and forward slashes are
/// accepted by both Win32 and every POSIX-emulation layer MSYS ships, so
/// normalising removes a possible source of trouble without removing anything
/// Unix relies on.
///
/// The presence check requires `--version` to EXIT SUCCESSFULLY, not merely to
/// spawn -- `.output().ok()` alone only catches "no such program", and on a
/// native Windows runner there IS a program named `bash` on PATH even with no
/// usable shell behind it: `C:\Windows\System32\bash.exe`, the WSL launcher
/// stub, which spawns fine and then exits nonzero printing "Windows Subsystem
/// for Linux has no installed distributions." Measured on `build-windows` in
/// PR #1227: that is exactly what every one of this module's `run_subjects`
/// calls hit, because the runner's PATH puts System32 ahead of Git for
/// Windows' `bash.exe`. `verify_pr_stream`'s `tool_present` helper already
/// checks `.status.success()` for this reason, which is why ITS bash-invoking
/// tests reported PASS on the same runner -- they detected the same broken
/// `bash` and skipped, silently and correctly, while this module's weaker
/// check let three tests attempt to run a shell that cannot run anything.
fn run_subjects(files: &[&str], desktop_result: &str) -> Option<SubjectsRun> {
    use std::process::Command;
    let usable = Command::new("bash")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !usable {
        return None;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    for sub in ["dist", "dist-desktop"] {
        fs::create_dir_all(dir.path().join(sub)).expect("create the artifact directory");
    }
    for f in files {
        fs::write(dir.path().join(f), b"fixture\n").unwrap_or_else(|e| panic!("write {f}: {e}"));
    }
    let out_path = dir.path().join("github-output");
    fs::write(&out_path, "").expect("seed GITHUB_OUTPUT");
    let out_path_arg = out_path.to_string_lossy().replace('\\', "/");

    // A FILE, not `-c "<script>"` — the same choice `run_clamp` and
    // `verify_pr_stream`'s `scan.sh` invocation already make, and not by
    // accident. `-c` hands the whole multi-line, quote-heavy script through
    // as a single argv element, which on Windows means Rust's `Command` has
    // to re-encode it into ONE `CreateProcess` command-line string that MSYS
    // bash then has to decode back into the same bytes -- a round trip this
    // codebase has never previously asked of a script this size, unlike every
    // other cross-platform harness test here. A file sidesteps the whole
    // question: bash opens and reads it directly, so there is nothing for
    // argv-quoting to get wrong. (This was the first suspect when
    // `a_full_release_attests_every_asset_it_publishes` and its siblings failed
    // on `build-windows` in PR #1227, but the log showed the real cause: the
    // WSL launcher stub answering to `bash`, which the presence check above
    // now screens out. The file is kept because it removes the question.)
    //
    // Invoked with the flags GitHub Actions itself uses for `shell: bash` --
    // `bash --noprofile --norc -eo pipefail {0}` -- so the harness runs the
    // step the way the runner does. The script sets `-eu` on its own, but
    // `pipefail` comes only from the runner, and the collector has pipelines
    // (`find ... | sort`) whose behaviour it changes.
    let script_path = dir.path().join("collect-subjects.sh");
    fs::write(&script_path, subjects_script()).expect("write the collector script");
    let out = Command::new("bash")
        .args(["--noprofile", "--norc", "-eo", "pipefail"])
        .arg(&script_path)
        .current_dir(dir.path())
        .env("GITHUB_OUTPUT", &out_path_arg)
        .env("DESKTOP_PUBLISH_RESULT", desktop_result)
        .output()
        .expect("run the subject collector");

    let emitted = fs::read_to_string(&out_path).expect("read back GITHUB_OUTPUT");
    let subjects: Vec<String> = emitted
        .lines()
        .skip_while(|l| l.trim() != "paths<<SUBJECTS_EOF")
        .skip(1)
        .take_while(|l| l.trim() != "SUBJECTS_EOF")
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    Some(SubjectsRun {
        ok: out.status.success(),
        subjects,
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Every asset a full release builds, and every manifest it publishes, is a
/// subject attested: the eight of issue #1152, PRD #1859's two Linux collector
/// binaries, and issue #2833's second desktop manifest. The `-alpha-` copies
/// of the bundles are not subjects of their own: they never reach `attest`,
/// and they are byte-identical to the bundles here, which `gh attestation
/// verify` matches by digest ([`the_old_desktop_names_are_published_beside_the_new`]).
///
/// This is the assertion issue #1152 is actually about. The subject collection
/// matched six of them, and the two it missed were the checksum manifests — the
/// files a user reads to validate all the others, so the ones most worth
/// swapping.
#[test]
fn a_full_release_attests_every_asset_it_publishes() {
    let files = [
        "dist/dot-agent-deck-linux-amd64",
        "dist/dot-agent-deck-linux-arm64",
        "dist/dot-agent-deck-darwin-amd64",
        "dist/dot-agent-deck-darwin-arm64",
        "dist/dot-agent-deck-collector-linux-amd64",
        "dist/dot-agent-deck-collector-linux-arm64",
        "dist/checksums.txt",
        "dist-desktop/dot-agent-deck-desktop-linux-amd64.deb",
        "dist-desktop/dot-agent-deck-desktop-macos-arm64.dmg",
        "dist-desktop/checksums-desktop.txt",
        "dist-desktop/checksums-desktop-alpha.txt",
    ];
    let Some(run) = run_subjects(&files, "success") else {
        eprintln!("SKIP: the subject-collection tests need `bash` on PATH");
        return;
    };
    assert!(
        run.ok,
        "the collector failed on a complete set of artifacts\n{}",
        run.diagnostics()
    );

    let mut want: Vec<String> = files.iter().map(|f| (*f).to_string()).collect();
    want.sort();
    let mut got = run.subjects.clone();
    got.sort();
    assert_eq!(
        got,
        want,
        "the attested set is not the published set. Every file a full release uploads must be a \
         subject -- #1152 is what happens when two of them are not.\n{}",
        run.diagnostics()
    );
}

/// A wholly failed desktop matrix still attests the CLI assets **and the CLI
/// manifest**.
///
/// The CLI half must never be hostage to the desktop half: `needs:` on a matrix
/// job resolves to the aggregate, which is the defect Greptile's P1 found in
/// `desktop-publish` on #768 and which this job's `if:` gate exists to avoid.
/// #1152 adds a second way to get it wrong — treating the desktop manifest as
/// required unconditionally — so the case is pinned rather than reasoned about.
#[test]
fn a_wholly_failed_desktop_matrix_still_attests_the_cli_assets() {
    let files = [
        "dist/dot-agent-deck-linux-amd64",
        "dist/dot-agent-deck-darwin-arm64",
        "dist/checksums.txt",
    ];
    let Some(run) = run_subjects(&files, "failure") else {
        eprintln!("SKIP: the subject-collection tests need `bash` on PATH");
        return;
    };
    assert!(
        run.ok,
        "a failed desktop matrix made the collector fail, discarding the CLI binaries' \
         attestations. That is the #768 defect, one job over.\n{}",
        run.diagnostics()
    );
    assert!(
        run.subjects.contains(&"dist/checksums.txt".to_string()),
        "the CLI manifest is missing from {:?}. It is published on every release, desktop or \
         not.\n{}",
        run.subjects,
        run.diagnostics()
    );
    assert_eq!(
        run.subjects.len(),
        3,
        "unexpected subjects: {:?}\n{}",
        run.subjects,
        run.diagnostics()
    );
}

/// A CLI manifest that did not arrive fails the collection rather than being
/// quietly dropped.
///
/// `finalize` cannot succeed without publishing `checksums.txt`, and `attest`
/// runs only when `finalize` succeeded — so its absence here is broken wiring,
/// and the alternative to failing is a release whose manifest silently carries
/// no provenance. The symptom of that is a `404` weeks later, which is what
/// #1152 was filed about.
#[test]
fn a_missing_cli_manifest_fails_the_collection() {
    let Some(run) = run_subjects(&["dist/dot-agent-deck-linux-amd64"], "skipped") else {
        eprintln!("SKIP: the subject-collection tests need `bash` on PATH");
        return;
    };
    assert!(
        !run.ok,
        "the collector accepted a run with no `dist/checksums.txt` and emitted {:?}\n{}",
        run.subjects,
        run.diagnostics()
    );
}

/// A desktop manifest that did not arrive fails the collection **when
/// `desktop-publish` succeeded**, and only then.
///
/// Greptile's P1 on #1227, and the asymmetry is the whole finding. That job
/// publishes the manifest, uploads it as an artifact, and only then appends the
/// release note saying every asset here carries provenance — in that order,
/// under `bash -e`. So `success` means the claim is on the release: attesting
/// around a missing manifest would leave a published security claim false while
/// the run stayed green. Any other result means no desktop asset reached the
/// release and no claim was made, so the CLI assets must still be attested.
#[test]
fn a_missing_desktop_manifest_fails_only_when_its_claim_was_published() {
    let files = [
        "dist/dot-agent-deck-linux-amd64",
        "dist/checksums.txt",
        "dist-desktop/dot-agent-deck-desktop-linux-amd64.deb",
    ];
    let Some(claimed) = run_subjects(&files, "success") else {
        eprintln!("SKIP: the subject-collection tests need `bash` on PATH");
        return;
    };
    assert!(
        !claimed.ok,
        "`desktop-publish` succeeded -- so the release body already says \
         the desktop manifests carry provenance -- and the collector attested without \
         them anyway. A green run must not leave that claim false.\n{}",
        claimed.diagnostics()
    );
    // Issue #2833: each of the two desktop manifests missing alone is the
    // same broken hand-off.
    for (present, absent) in [
        ("checksums-desktop.txt", "checksums-desktop-alpha.txt"),
        ("checksums-desktop-alpha.txt", "checksums-desktop.txt"),
    ] {
        let present_path = format!("dist-desktop/{present}");
        let mut with_one: Vec<&str> = files.to_vec();
        with_one.push(&present_path);
        let half = run_subjects(&with_one, "success").expect("bash was there a moment ago");
        assert!(
            !half.ok,
            "`desktop-publish` succeeded and `{absent}` did not arrive, and the collector \
             attested without it.\n{}",
            half.diagnostics()
        );
    }

    let unclaimed = run_subjects(&files, "failure").expect("bash was there a moment ago");
    assert!(
        unclaimed.ok,
        "`desktop-publish` did not succeed, so nothing desktop reached the release and there is \
         no manifest to expect. Failing here would discard the CLI binaries' attestations for a \
         bundler's failure -- the #768 defect again.\n{}",
        unclaimed.diagnostics()
    );
    assert!(
        unclaimed
            .subjects
            .contains(&"dist/checksums.txt".to_string()),
        "the CLI assets were not attested: {:?}\n{}",
        unclaimed.subjects,
        unclaimed.diagnostics()
    );
}

/// The asset names a desktop app installed before issue #2833 asks every newer
/// release for, as `src/self_upgrade/detect.rs` and `src/self_upgrade/mod.rs`
/// spelled them until then. Literal on purpose: they are what shipped builds
/// carry, so they cannot follow a rename here.
#[cfg(unix)]
const OLD_DESKTOP_ASSETS: [&str; 2] = [
    "dot-agent-deck-desktop-alpha-macos-arm64.dmg",
    "dot-agent-deck-desktop-alpha-linux-amd64.deb",
];
#[cfg(unix)]
const OLD_DESKTOP_MANIFEST: &str = "checksums-desktop-alpha.txt";

/// The names this build's self-upgrade asks for (`Platform::desktop_asset`
/// and `DESKTOP_MANIFEST`, pinned to the same strings by
/// `platform_assets_match_release_names` in `src/self_upgrade/detect.rs`).
#[cfg(unix)]
const NEW_DESKTOP_ASSETS: [&str; 2] = [
    "dot-agent-deck-desktop-macos-arm64.dmg",
    "dot-agent-deck-desktop-linux-amd64.deb",
];
#[cfg(unix)]
const NEW_DESKTOP_MANIFEST: &str = "checksums-desktop.txt";

/// The SHA-256 `manifest` lists for `asset`, read the way self-upgrade's
/// `manifest_entry` reads it: `<64 hex>  <name>` lines, exactly one entry for
/// the name. `None` when there is none or more than one.
#[cfg(unix)]
fn manifest_entry(manifest: &str, asset: &str) -> Option<String> {
    let entries: Vec<&str> = manifest
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (Some(hash), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
                return None;
            };
            (name.strip_prefix('*').unwrap_or(name) == asset && hash.len() == 64).then_some(hash)
        })
        .collect();
    match entries[..] {
        [hash] => Some(hash.to_string()),
        _ => None,
    }
}

/// What `desktop-publish`'s "Generate desktop checksums" step leaves in
/// `dist-desktop/` when the downloaded bundles are `bundles`, each file's
/// content being its own name: every file by name, and whether the step
/// succeeded. `None` when `bash` or `shasum` is missing.
#[cfg(unix)]
fn run_desktop_checksums(bundles: &[&str]) -> Option<(bool, BTreeMap<String, Vec<u8>>, String)> {
    use std::process::Command;
    let usable = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    };
    if !usable("bash", &["--version"]) || !usable("shasum", &["--version"]) {
        return None;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let dist = dir.path().join("dist-desktop");
    fs::create_dir_all(&dist).expect("create dist-desktop");
    for bundle in bundles {
        fs::write(dist.join(bundle), format!("bytes of {bundle}\n")).expect("write a bundle");
    }
    let script_path = dir.path().join("checksums.sh");
    fs::write(
        &script_path,
        job_step_script("desktop-publish", "Generate desktop checksums"),
    )
    .expect("write the checksums script");
    // The flags GitHub Actions runs `shell: bash` with, as `run_subjects` does.
    let out = Command::new("bash")
        .args(["--noprofile", "--norc", "-eo", "pipefail"])
        .arg(&script_path)
        .current_dir(dir.path())
        .output()
        .expect("run the checksums step");
    let files = fs::read_dir(&dist)
        .expect("read dist-desktop")
        .map(|entry| {
            let entry = entry.expect("a dist-desktop entry");
            (
                entry.file_name().to_string_lossy().into_owned(),
                fs::read(entry.path()).expect("read a dist-desktop file"),
            )
        })
        .collect();
    let log = format!(
        "--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Some((out.status.success(), files, log))
}

/// Scenario: run the release's real "Generate desktop checksums" step over a
/// full set of renamed bundles, then over a release whose macOS leg failed.
/// An app installed before issue #2833 asks for the `-alpha-` asset and its
/// manifest and finds exactly one matching entry for byte-identical bytes; a
/// current app asks for the new names and finds them the same way, and no
/// manifest mixes the two sets.
#[cfg(unix)]
#[test]
fn the_old_desktop_names_are_published_beside_the_new() {
    let full: Vec<&str> = NEW_DESKTOP_ASSETS.to_vec();
    let partial = vec!["dot-agent-deck-desktop-linux-amd64.deb"];
    for bundles in [full, partial] {
        let Some((ok, files, log)) = run_desktop_checksums(&bundles) else {
            eprintln!("SKIP: the desktop checksums test needs `bash` and `shasum` on PATH");
            return;
        };
        assert!(ok, "the checksums step failed on {bundles:?}\n{log}");
        let manifest = |name: &str| {
            String::from_utf8(
                files
                    .get(name)
                    .unwrap_or_else(|| panic!("no {name} in {:?}\n{log}", files.keys()))
                    .clone(),
            )
            .expect("a UTF-8 manifest")
        };
        let new_manifest = manifest(NEW_DESKTOP_MANIFEST);
        let old_manifest = manifest(OLD_DESKTOP_MANIFEST);
        for new in &bundles {
            let suffix = new
                .strip_prefix("dot-agent-deck-desktop-")
                .expect("a current bundle name");
            let old = format!("dot-agent-deck-desktop-alpha-{suffix}");
            assert!(
                OLD_DESKTOP_ASSETS.contains(&old.as_str()),
                "{old} is not a name an install from before #2833 asks for"
            );
            let bytes = &files[*new];
            assert_eq!(
                files.get(&old),
                Some(bytes),
                "{old} is missing or differs from {new}: an app installed before the rename \
                 would not find its upgrade\n{log}"
            );
            let digest = manifest_entry(&new_manifest, new);
            assert!(
                digest.is_some(),
                "{NEW_DESKTOP_MANIFEST} has no single entry for {new}:\n{new_manifest}"
            );
            assert_eq!(
                manifest_entry(&old_manifest, &old),
                digest,
                "{OLD_DESKTOP_MANIFEST} does not list {old} with {new}'s digest:\n{old_manifest}"
            );
        }
        // Each manifest lists its own name set and nothing else.
        for (manifest_name, text, names) in [
            (NEW_DESKTOP_MANIFEST, &new_manifest, NEW_DESKTOP_ASSETS),
            (OLD_DESKTOP_MANIFEST, &old_manifest, OLD_DESKTOP_ASSETS),
        ] {
            assert_eq!(
                text.lines().count(),
                bundles.len(),
                "{manifest_name}:\n{text}"
            );
            for line in text.lines() {
                let listed = line.split_whitespace().nth(1).unwrap_or_default();
                assert!(
                    names.contains(&listed),
                    "{manifest_name} lists {listed}, outside its own name set:\n{text}"
                );
            }
        }
    }
}

/// Scenario: a downloaded `desktop-bundle-*` artifact that already carries an
/// `-alpha-` file makes the checksums step fail instead of listing an old name
/// in the current manifest.
#[cfg(unix)]
#[test]
fn an_old_desktop_name_in_a_bundle_artifact_fails_the_checksums_step() {
    let Some((ok, _, log)) = run_desktop_checksums(&[
        "dot-agent-deck-desktop-linux-amd64.deb",
        "dot-agent-deck-desktop-alpha-linux-amd64.deb",
    ]) else {
        eprintln!("SKIP: the desktop checksums test needs `bash` and `shasum` on PATH");
        return;
    };
    assert!(!ok, "the checksums step accepted an -alpha- bundle\n{log}");
}

/// The jobs that run third-party build code Renovate can land on `main`
/// unattended (issue #2797): every crate's `build.rs` and `cargo install cross`
/// in `build`, the desktop crate's Rust graph and `pnpm install` in
/// `desktop-bundle`. Neither writes to the repository -- both hand their output
/// on as run artifacts -- so neither may hold a writing token.
const THIRD_PARTY_BUILD_JOBS: [&str; 2] = ["build", "desktop-bundle"];

/// The entries of a job's own `permissions:` mapping, or `None` when the job
/// declares none and so inherits the workflow-level `contents: write`.
fn job_permissions(block: &str) -> Option<Vec<String>> {
    let code = code(block);
    let mut lines = code.lines();
    let header = lines.by_ref().find(|l| l.starts_with("    permissions:"))?;
    let inline = header.trim_start_matches("    permissions:").trim();
    if !inline.is_empty() {
        // `read-all`, `write-all` or `{}`: one value, not a mapping.
        return Some(vec![inline.to_string()]);
    }
    Some(
        lines
            .take_while(|l| l.trim().is_empty() || l.starts_with("      "))
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Scenario: Reads `build` and `desktop-bundle` from release.yml and checks
/// each declares its own `permissions:` granting `contents: read` and no write
/// scope, so a compromised dependency in either cannot write to the repository
/// or its releases on the next tag.
#[test]
fn third_party_build_jobs_hold_a_read_only_token() {
    let all = jobs(&workflow());
    for name in THIRD_PARTY_BUILD_JOBS {
        let perms = job_permissions(job(&all, name)).unwrap_or_else(|| {
            panic!(
                "`{name}` declares no job-level `permissions:`, so it inherits the \
                 workflow-level `contents: write` while running third-party build code \
                 (issue #2797). Give it `permissions: contents: read`."
            )
        });
        assert!(
            perms.iter().any(|p| p == "contents: read"),
            "`{name}` must declare `contents: read` (it checks out the repository); \
             got {perms:?}"
        );
        for p in &perms {
            assert!(
                p.ends_with(": read") || p.ends_with(": none"),
                "`{name}` grants `{p}`. This job runs build scripts and package installs \
                 Renovate can update unattended, and writes nothing to the repository: \
                 its outputs are run artifacts, published by `finalize` or \
                 `desktop-publish`. Keep write scopes on the publishing jobs (issue #2797)."
            );
        }
    }
}

/// Scenario: Reads every `actions/checkout` step of `build` and
/// `desktop-bundle` and checks each sets `persist-credentials: false`, so the
/// checkout token is not left in `.git/config` for the build code those jobs
/// run.
#[test]
fn third_party_build_jobs_do_not_persist_checkout_credentials() {
    let all = jobs(&workflow());
    for name in THIRD_PARTY_BUILD_JOBS {
        let checkouts: Vec<String> = steps(job(&all, name))
            .iter()
            .map(|s| step_code(s))
            .filter(|s| step_uses(s).is_some_and(|u| u.starts_with("actions/checkout@")))
            .collect();
        assert!(
            !checkouts.is_empty(),
            "`{name}` has no `actions/checkout` step; this guard would pass vacuously. \
             If the job no longer checks out, update the guard rather than deleting it."
        );
        for step in checkouts {
            assert!(
                step.lines().any(|l| {
                    l.trim()
                        .strip_prefix("persist-credentials:")
                        .is_some_and(|v| unquote(v.trim()) == "false")
                }),
                "`{name}`'s checkout must set `persist-credentials: false` (issue #2797): \
                 otherwise the token sits in `.git/config` for every build script and \
                 install script the job runs.\n{step}"
            );
        }
    }
}

/// A YAML scalar with one layer of matching single or double quotes removed.
fn unquote(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
}

/// The action a step's code runs, from its `uses:` key in either position
/// (`- uses:` or a `uses:` line under `- name:`), unquoted.
fn step_uses(step: &str) -> Option<&str> {
    step.lines().find_map(|l| {
        let l = l.trim();
        let l = l.strip_prefix("- ").unwrap_or(l);
        l.strip_prefix("uses:").map(|v| unquote(v.trim()))
    })
}

/// Scenario: Feeds the two guards above a release.yml with `build`'s
/// permissions widened, `desktop-bundle`'s permissions removed, a checkout's
/// `persist-credentials: false` deleted, and a second, quoted checkout without
/// it added, and checks each edit is rejected.
#[test]
fn third_party_build_job_guards_reject_workflow_mutations() {
    let original = workflow();
    let build = job(&jobs(&original), "build").to_string();
    let bundle = job(&jobs(&original), "desktop-bundle").to_string();
    let perms_block = "    permissions:\n      contents: read\n";

    let widened = replace_once(
        &original,
        &build,
        &replace_once(
            &build,
            perms_block,
            "    permissions:\n      contents: write\n",
        ),
    );
    let removed = replace_once(&original, &bundle, &replace_once(&bundle, perms_block, ""));
    let persisted = replace_once(
        &original,
        &build,
        &replace_once(&build, "          persist-credentials: false\n", ""),
    );
    let quoted_checkout = replace_once(
        &original,
        &bundle,
        &bundle.replacen(
            "    steps:\n",
            "    steps:\n      - name: Second checkout\n        uses: \"actions/checkout@pinned\"\n",
            1,
        ),
    );
    let cases: [(&str, String, fn()); 4] = [
        (
            "build takes contents: write",
            widened,
            third_party_build_jobs_hold_a_read_only_token,
        ),
        (
            "desktop-bundle inherits the workflow permissions",
            removed,
            third_party_build_jobs_hold_a_read_only_token,
        ),
        (
            "build persists checkout credentials",
            persisted,
            third_party_build_jobs_do_not_persist_checkout_credentials,
        ),
        (
            "desktop-bundle adds a quoted checkout that persists credentials",
            quoted_checkout,
            third_party_build_jobs_do_not_persist_checkout_credentials,
        ),
    ];
    for (label, mutated, guard) in cases {
        WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = Some(mutated));
        let rejected = std::panic::catch_unwind(guard).is_err();
        WORKFLOW_OVERRIDE.with(|slot| *slot.borrow_mut() = None);
        assert!(rejected, "mutation accepted: {label}");
    }
}

/// The shared `cross` build step (issue #2798).
const CROSS_BUILD_ACTION: &str = ".github/actions/cross-build/action.yml";
const CROSSBUILD_CHECK: &str = ".github/workflows/aarch64-crossbuild-check.yml";
const VERIFY_BAKED_VERSION: &str = ".github/scripts/verify-baked-version.sh";

fn read_repo_file(rel: &str) -> String {
    let path = repo_root().join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The steps in `block` that run the shared cross-build action.
fn cross_build_steps(block: &str) -> Vec<String> {
    steps(block)
        .iter()
        .map(|s| step_code(s))
        .filter(|s| s.contains("uses: ./.github/actions/cross-build"))
        .collect()
}

/// The value of `key:` in a step's code, trimmed.
fn step_value(step: &str, key: &str) -> Option<String> {
    step.lines().find_map(|l| {
        l.trim()
            .strip_prefix(key)
            .and_then(|rest| rest.strip_prefix(':'))
            .map(|v| v.trim().to_string())
    })
}

/// Scenario: Reads release.yml's `build` job and the aarch64 cross-build check
/// and checks both build with `cross` only through `.github/actions/cross-build`,
/// the release passing the version it publishes and the check a non-empty
/// sentinel, so the presubmit check runs the release's version injection and
/// assertion rather than a bare `cross build`.
#[test]
fn the_crossbuild_check_and_the_release_share_the_cross_build_step() {
    let all = jobs(&workflow());
    let build = job(&all, "build");
    let check = read_repo_file(CROSSBUILD_CHECK);

    for (what, block) in [
        ("release.yml's `build` job", build),
        (CROSSBUILD_CHECK, &check),
    ] {
        assert!(
            !code(block).contains("cross build"),
            "{what} runs `cross build` itself. Both workflows must build with cross \
             through `.github/actions/cross-build`, or the check stops running the \
             release's version injection and the two drift (issue #2798)."
        );
    }

    let release_steps = cross_build_steps(build);
    assert_eq!(
        release_steps.len(),
        1,
        "release.yml's `build` job must run `.github/actions/cross-build` exactly once"
    );
    let release_step = &release_steps[0];
    assert_eq!(
        step_value(release_step, "if").as_deref(),
        Some("matrix.use_cross"),
        "the cross-build step must run on the cross leg"
    );
    assert_eq!(
        step_value(release_step, "version").as_deref(),
        Some("${{ needs.prepare.outputs.version }}"),
        "the release's cross build must inject and verify the version `prepare` computed"
    );
    assert_eq!(
        step_value(release_step, "target").as_deref(),
        Some("${{ matrix.target }}")
    );

    let check_steps = cross_build_steps(&check);
    assert_eq!(
        check_steps.len(),
        1,
        "{CROSSBUILD_CHECK} must run `.github/actions/cross-build` exactly once"
    );
    let sentinel = step_value(&check_steps[0], "version").unwrap_or_default();
    assert!(
        sentinel.starts_with("0.0.0-") && sentinel.contains("${{ github.run_id }}"),
        "the cross-build check must inject a per-run sentinel version (a SemVer \
         prerelease, or build.rs ignores it), got `{sentinel}`"
    );
    assert_eq!(
        step_value(&check_steps[0], "target").as_deref(),
        Some("aarch64-unknown-linux-gnu")
    );

    // A change to the shared step must run the check that exercises it.
    for path in [
        ".github/actions/cross-build/**",
        VERIFY_BAKED_VERSION,
        "build.rs",
        "build_version_resolve.rs",
        "build_version_emit.rs",
        "src/build.rs",
    ] {
        assert!(
            code(&check).contains(&format!("- \"{path}\"")),
            "{CROSSBUILD_CHECK}'s `paths:` must list `{path}`, or a change to the \
             shared build step, or to the build script that resolves the injected \
             version, merges without the check that exercises it"
        );
    }
}

/// The steps of a composite action's `runs.steps`, each as its code lines.
fn action_steps(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current: Option<Vec<String>> = None;
    for line in code(text).lines() {
        if line.starts_with("    - ") {
            if let Some(body) = current.take() {
                out.push(body.join("\n"));
            }
            current = Some(vec![line.to_string()]);
            continue;
        }
        if !line.trim().is_empty() && !line.starts_with("      ") {
            if let Some(body) = current.take() {
                out.push(body.join("\n"));
            }
            continue;
        }
        if let Some(body) = current.as_mut() {
            body.push(line.to_string());
        }
    }
    if let Some(body) = current.take() {
        out.push(body.join("\n"));
    }
    out
}

/// The checks behind [`the_cross_build_step_forwards_and_verifies_the_version`],
/// over the action's text so the mutation test can feed it an edited copy.
fn assert_cross_build_action(text: &str) {
    let all_steps = action_steps(text);
    let find = |needle: &str| {
        all_steps
            .iter()
            .position(|s| s.contains(needle))
            .unwrap_or_else(|| panic!("{CROSS_BUILD_ACTION} has no step running `{needle}`"))
    };
    let build_at = find("cross build --release --target \"$TARGET\"");
    let verify_at = find(
        "scripts/verify-baked-version.sh\" \"target/$TARGET/release/dot-agent-deck\" \"$DAD_VERSION\" \"$(git rev-parse HEAD)\"",
    );
    let build = &all_steps[build_at];
    for required in [
        "DAD_VERSION: ${{ inputs.version }}",
        "CROSS_BUILD_ENV_PASSTHROUGH: DAD_VERSION",
        "CROSS_CONTAINER_OPTS: -e DAD_VERSION",
    ] {
        assert!(
            build.lines().any(|l| l.trim() == required),
            "{CROSS_BUILD_ACTION}'s build step lost `{required}`. The release's ARM64 \
             binary and the presubmit check both depend on it (issues #250 and #2798)."
        );
    }
    assert!(
        build_at < verify_at,
        "the version check must run after the build it checks"
    );
    let verify = &all_steps[verify_at];
    assert!(
        verify
            .lines()
            .any(|l| l.trim() == "DAD_VERSION: ${{ inputs.version }}"),
        "the version check must be given the injected version"
    );
    // Every step between and including the two must run unconditionally and
    // fail the job, or the check can be skipped while the build stays green.
    for step in &all_steps[build_at..=verify_at] {
        for key in ["if:", "continue-on-error:"] {
            assert!(
                !step.lines().any(|l| {
                    let l = l.trim();
                    l.strip_prefix("- ").unwrap_or(l).starts_with(key)
                }),
                "{CROSS_BUILD_ACTION} sets `{key}` on a step of the build-and-verify \
                 sequence; the version check must run, and fail the job, whenever the \
                 build does.\n{step}"
            );
        }
    }
}

/// Scenario: Reads `.github/actions/cross-build/action.yml` and checks its
/// build step injects the version and forwards it into the cross container
/// through both the passthrough allowlist and `docker run -e`, and that a later
/// step, with no `if:` or `continue-on-error:`, runs the baked-version check
/// against the binary it built.
#[test]
fn the_cross_build_step_forwards_and_verifies_the_version() {
    assert_cross_build_action(&read_repo_file(CROSS_BUILD_ACTION));
}

/// Scenario: Feeds the action guard copies of the cross-build action with the
/// version check disabled by `if:`, made non-fatal, moved before the build, and
/// with the container forwarding removed, and checks each copy is rejected.
#[test]
fn the_cross_build_step_guard_rejects_action_mutations() {
    let original = read_repo_file(CROSS_BUILD_ACTION);
    let verify_header = "    - name: Verify the injected version is baked into the binary\n";
    let build_header = "    - name: Build with cross, forwarding DAD_VERSION into the container\n";
    let cases = [
        (
            "verify disabled",
            replace_once(
                &original,
                verify_header,
                &format!("{verify_header}      if: ${{{{ false }}}}\n"),
            ),
        ),
        (
            "verify non-fatal",
            replace_once(
                &original,
                verify_header,
                &format!("{verify_header}      continue-on-error: true\n"),
            ),
        ),
        (
            "build conditional",
            replace_once(
                &original,
                build_header,
                &format!("{build_header}      if: ${{{{ false }}}}\n"),
            ),
        ),
        (
            "passthrough removed",
            replace_once(
                &original,
                "        CROSS_BUILD_ENV_PASSTHROUGH: DAD_VERSION\n",
                "",
            ),
        ),
        (
            "container opts removed",
            replace_once(
                &original,
                "        CROSS_CONTAINER_OPTS: -e DAD_VERSION\n",
                "",
            ),
        ),
        ("verify moved before build", {
            let at = original.find(build_header).expect("build step");
            let verify_start = original
                .find("    # Both channels above")
                .expect("verify comment");
            let (head, rest) = original.split_at(at);
            let build_and_comment = &rest[..verify_start - at];
            let verify = &rest[verify_start - at..];
            format!("{head}{verify}{build_and_comment}")
        }),
    ];
    for (label, mutated) in cases {
        let text = mutated.clone();
        let rejected = std::panic::catch_unwind(move || assert_cross_build_action(&text)).is_err();
        assert!(rejected, "mutation accepted: {label}");
    }
}

/// Scenario: Runs `verify-baked-version.sh` against fixture binaries laid out
/// like a real artifact's rodata and checks it passes ones whose build id is
/// the version followed by the built commit's sha, and fails one without the
/// version, ones whose real version only contains the expected one (a `git
/// describe` prerelease fallback, `0.52.2` inside `0.52.20`, a prerelease named
/// like a build-id suffix), one with no commit in its build id, a missing
/// binary, an empty version and a commit that is not a full sha.
#[cfg(unix)]
#[test]
fn the_baked_version_check_fails_unless_the_binary_carries_the_version() {
    use std::process::Command;
    let usable = Command::new("bash")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !usable {
        eprintln!("SKIP: needs `bash` on PATH");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    // Rust string literals carry no terminator, so rodata packs the version
    // flush against its neighbours. These fixtures copy that layout from the
    // v0.52.2 aarch64 artifact, where the version appeared as
    // `confirmed0.52.2RestartDaemon` and the build id as
    // `semver0.52.2-g1db3548dot-agent-deck-desktop`.
    let fixture = |name: &str, version: &str, build_id_suffix: &str| {
        let path = dir.path().join(name);
        let body = format!(
            "\x7fELF\x00confirmed{version}RestartDaemon\x00semver{version}-{build_id_suffix}dot-agent-deck-desktop\x00"
        );
        fs::write(&path, body).expect("fixture");
        path
    };
    let commit = "1db3548c0ffee0123456789abcdef0123456789a";
    let version = "0.0.0-crossbuild-check.42";
    let with = fixture("with", version, "g1db3548");
    let with_longer_sha = fixture("with-longer-sha", version, "g1db3548c0");
    let with_dirty = fixture("with-dirty", version, "g1db3548-dirty");
    let without = fixture("without", "0.52.2", "g1db3548");
    // Issue #2826: a release whose DAD_VERSION did not reach the container
    // falls back to `git describe`. A previous tag that merely extends the
    // expected version used to pass a substring match; one whose prerelease is
    // named like a build-id suffix passed a match on the suffix's shape.
    let prerelease_fallback = fixture("prerelease-fallback", "0.52.2-rc.1", "g1db3548");
    let longer_patch = fixture("longer-patch", "0.52.20", "g1db3548");
    let sha_named_prerelease = fixture("sha-named-prerelease", "0.52.2-gdeadbee", "g1db3548");
    let unknown_named_prerelease =
        fixture("unknown-named-prerelease", "0.52.2-unknown", "g1db3548");
    // No git in the build container: the version may be right, but nothing
    // ties the binary to the commit, so the check refuses it.
    let no_commit = fixture("no-commit", version, "unknown");
    let script = repo_root().join(VERIFY_BAKED_VERSION);
    let run = |bin: &Path, version: &str, commit: &str| {
        Command::new("bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail"])
            .arg(&script)
            .arg(bin)
            .arg(version)
            .arg(commit)
            .output()
            .expect("run verify-baked-version.sh")
    };

    for (label, bin) in [
        ("a `-g<sha>` build id", &with),
        ("a build id with a longer short sha", &with_longer_sha),
        ("a `-dirty` build id", &with_dirty),
    ] {
        let ok = run(bin, version, commit);
        assert!(
            ok.status.success(),
            "a binary carrying the version in {label} must pass: {}",
            String::from_utf8_lossy(&ok.stdout)
        );
    }
    let absent = dir.path().join("absent");
    for (label, bin, v, c) in [
        (
            "binary without the version",
            without.as_path(),
            version,
            commit,
        ),
        (
            "binary built as a prerelease of the version",
            prerelease_fallback.as_path(),
            "0.52.2",
            commit,
        ),
        (
            "binary whose version extends the expected one",
            longer_patch.as_path(),
            "0.52.2",
            commit,
        ),
        (
            "binary built as a prerelease named like a `-g<sha>` suffix",
            sha_named_prerelease.as_path(),
            "0.52.2",
            commit,
        ),
        (
            "binary built as a prerelease named `-unknown`",
            unknown_named_prerelease.as_path(),
            "0.52.2",
            commit,
        ),
        (
            "binary whose build id carries no commit",
            no_commit.as_path(),
            version,
            commit,
        ),
        (
            "binary built from another commit",
            with.as_path(),
            version,
            "deadbee00000000000000000000000000000000a",
        ),
        ("missing binary", absent.as_path(), version, commit),
        ("empty version", with.as_path(), "", commit),
        ("empty commit", with.as_path(), version, ""),
        ("abbreviated commit", with.as_path(), version, "1db3548"),
    ] {
        let out = run(bin, v, c);
        assert!(
            !out.status.success(),
            "{label} must fail the check:\n{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("::error::"),
            "{label} must report a workflow error annotation"
        );
    }
}

/// The shared Windows release build (PRD #164).
const WINDOWS_BUILD_ACTION: &str = ".github/actions/windows-release-build/action.yml";
const USES_WINDOWS_BUILD: &str = "./.github/actions/windows-release-build";
const DETECT_RS: &str = "src/self_upgrade/detect.rs";

/// The target each `Platform` variant is built as. The asset NAMES are not
/// here: they are read from `Platform::cli_asset`.
const CLI_TARGETS: [(&str, &str); 6] = [
    ("LinuxAmd64", "x86_64-unknown-linux-gnu"),
    ("LinuxArm64", "aarch64-unknown-linux-gnu"),
    ("MacosAmd64", "x86_64-apple-darwin"),
    ("MacosArm64", "aarch64-apple-darwin"),
    ("WindowsAmd64", "x86_64-pc-windows-msvc"),
    ("WindowsArm64", "aarch64-pc-windows-msvc"),
];

/// `Platform::cli_asset`'s arms as `variant -> asset name`, parsed from the
/// source because this crate does not depend on the deck's.
fn upgrade_cli_assets() -> BTreeMap<String, String> {
    let file = syn::parse_file(&read_repo_file(DETECT_RS)).expect("detect.rs parses");
    let body = file
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Impl(i) if i.trait_.is_none() => Some(i),
            _ => None,
        })
        .flat_map(|i| &i.items)
        .find_map(|item| match item {
            syn::ImplItem::Fn(f) if f.sig.ident == "cli_asset" => Some(&f.block),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{DETECT_RS} has no `cli_asset` method"));
    let Some(syn::Stmt::Expr(syn::Expr::Match(m), _)) = body.stmts.last() else {
        panic!("{DETECT_RS}'s `cli_asset` is no longer one `match`; update this reader");
    };
    m.arms
        .iter()
        .map(|arm| {
            let (syn::Pat::Path(pat), syn::Expr::Lit(body)) = (&arm.pat, &*arm.body) else {
                panic!("a `cli_asset` arm is not `Variant => \"name\"`; update this reader");
            };
            let syn::Lit::Str(name) = &body.lit else {
                panic!("a `cli_asset` arm does not return a string literal");
            };
            let variant = pat.path.segments.last().expect("a path").ident.to_string();
            (variant, name.value())
        })
        .collect()
}

/// One leg of a job's `strategy.matrix.include`, as its string and bool values.
type Leg = BTreeMap<String, String>;

fn matrix_legs(text: &str, job: &str) -> Vec<Leg> {
    use yaml_rust2::{Yaml, YamlLoader};
    let docs = YamlLoader::load_from_str(text).expect("the workflow is valid YAML");
    docs[0]["jobs"][job]["strategy"]["matrix"]["include"]
        .as_vec()
        .unwrap_or_else(|| panic!("`{job}` has no `strategy.matrix.include`"))
        .iter()
        .map(|leg| {
            leg.as_hash()
                .expect("a matrix entry is a mapping")
                .iter()
                .map(|(k, v)| {
                    let v = match v {
                        Yaml::Boolean(b) => b.to_string(),
                        other => other.as_str().unwrap_or_default().to_string(),
                    };
                    (k.as_str().unwrap_or_default().to_string(), v)
                })
                .collect()
        })
        .collect()
}

/// `WINDOWS_BUILDS_PUBLISHED` in `detect.rs`, read from the source like
/// [`upgrade_cli_assets`].
fn windows_builds_published() -> bool {
    let file = syn::parse_file(&read_repo_file(DETECT_RS)).expect("detect.rs parses");
    file.items
        .iter()
        .find_map(|item| match item {
            syn::Item::Const(c) if c.ident == "WINDOWS_BUILDS_PUBLISHED" => match &*c.expr {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(b),
                    ..
                }) => Some(b.value),
                _ => panic!("{DETECT_RS}'s `WINDOWS_BUILDS_PUBLISHED` is not `true` or `false`"),
            },
            _ => None,
        })
        .unwrap_or_else(|| panic!("{DETECT_RS} has no `WINDOWS_BUILDS_PUBLISHED`"))
}

// The text that publishes Windows builds, as it goes back into the two
// workflows (docs/develop/windows.md). The guards below run on it while nothing
// is published, so what is added back is what they were written for.

const WINDOWS_AMD64_LEG: &str = r#"          - target: x86_64-pc-windows-msvc
            os: windows-latest
            artifact_suffix: windows-amd64
            use_cross: false
            binary_ext: ".exe"
"#;

/// A native ARM64 runner rather than a cross-compile, so the version check can
/// run the binary it built.
const WINDOWS_ARM64_LEG: &str = r#"          - target: aarch64-pc-windows-msvc
            os: windows-11-arm
            artifact_suffix: windows-arm64
            use_cross: false
            binary_ext: ".exe"
"#;

const WINDOWS_BUILD_STEP: &str = r#"      - name: Build for Windows and verify the released version
        if: runner.os == 'Windows'
        uses: ./.github/actions/windows-release-build
        with:
          target: ${{ matrix.target }}
          version: ${{ needs.prepare.outputs.version }}
"#;

/// After the Homebrew steps in release-publish.yml's `publish` job (issue
/// #2878 moved them there from release.yml's `finalize`): generating the
/// manifest fails when `checksums.txt` lacks either Windows file, and by then
/// the formula is out.
const SCOOP_STEPS: &str = r#"      - name: Generate Scoop manifest
        env:
          RELEASE_VERSION: ${{ steps.gate.outputs.version }}
          CHANNEL_NAME: ${{ steps.channel.outputs.name }}
        run: task scoop-manifest "VERSION=v$RELEASE_VERSION" "NAME=$CHANNEL_NAME"
      - name: Publish Scoop manifest
        env:
          SCOOP_BUCKET_TOKEN: ${{ secrets.SCOOP_BUCKET_TOKEN }}
          RELEASE_VERSION: ${{ steps.gate.outputs.version }}
          CHANNEL_NAME: ${{ steps.channel.outputs.name }}
        run: task scoop-publish "VERSION=v$RELEASE_VERSION" "NAME=$CHANNEL_NAME"
"#;

fn insert_after(text: &str, anchor: &str, added: &str) -> String {
    replace_once(text, anchor, &format!("{anchor}{added}"))
}

fn with_windows_legs(release: &str) -> String {
    let last_leg = "            artifact_suffix: darwin-arm64\n            use_cross: false\n            binary_ext: \"\"\n";
    insert_after(
        release,
        last_leg,
        &format!("{WINDOWS_AMD64_LEG}{WINDOWS_ARM64_LEG}"),
    )
}

fn with_windows_build_step(release: &str) -> String {
    // The Windows runners' default shell is PowerShell.
    let text = replace_once(
        release,
        "      - name: Package\n",
        &format!("{WINDOWS_BUILD_STEP}      - name: Package\n        shell: bash\n"),
    );
    replace_once(
        &text,
        "        if: ${{ !matrix.use_cross }}\n",
        "        if: ${{ !matrix.use_cross && runner.os != 'Windows' }}\n",
    )
}

fn with_scoop_steps(publish: &str) -> String {
    insert_after(
        publish,
        "        run: task homebrew-publish \"VERSION=v$RELEASE_VERSION\" \"NAME=$CHANNEL_NAME\"\n",
        SCOOP_STEPS,
    )
}

fn with_windows_check_on_main(ci: &str) -> String {
    replace_once(
        ci,
        "    if: github.event_name == 'workflow_dispatch' && inputs.build_windows && needs.changes.outputs.devbox_only != 'true' && needs.changes.outputs.flake_only != 'true'\n",
        "    if: github.event_name != 'pull_request' && needs.changes.outputs.devbox_only != 'true' && needs.changes.outputs.flake_only != 'true' && (github.event_name != 'workflow_dispatch' || inputs.build_windows)\n",
    )
}

fn ci_workflow() -> String {
    read_repo_file(".github/workflows/ci.yml")
}

/// release-publish.yml, which publishes the draft release.yml uploads and
/// then the Homebrew formula (issue #2878).
fn publish_workflow() -> String {
    read_repo_file(".github/workflows/release-publish.yml")
}

/// release.yml, release-publish.yml and ci.yml as they are once Windows builds
/// are published: the files themselves when they are, and otherwise with the
/// text above added.
fn published_workflows() -> (String, String, String) {
    let (release, publish, ci) = (workflow(), publish_workflow(), ci_workflow());
    if windows_builds_published() {
        return (release, publish, ci);
    }
    (
        with_windows_build_step(&with_windows_legs(&release)),
        with_scoop_steps(&publish),
        with_windows_check_on_main(&ci),
    )
}

/// Each thing that has to change for a release to publish Windows builds, and
/// whether it is in place in these three workflows.
fn windows_publishing_pieces(release: &str, publish: &str, ci: &str) -> Vec<(&'static str, bool)> {
    use yaml_rust2::YamlLoader;
    let legs = matrix_legs(release, "build");
    let has_leg = |target: &str| legs.iter().any(|leg| leg["target"] == target);
    let all = jobs(release);
    let anywhere = |needle: &str| all.values().any(|block| code(block).contains(needle));
    let publishing = jobs(publish);
    let when_published = |needle: &str| {
        publishing
            .values()
            .any(|block| code(block).contains(needle))
    };

    let ci = YamlLoader::load_from_str(ci).expect("ci.yml is valid YAML");
    let job = &ci[0]["jobs"]["build-windows-release"];
    let condition = job["if"]
        .as_str()
        .expect("`build-windows-release` has a condition");
    let dispatch_only = condition
        .starts_with("github.event_name == 'workflow_dispatch' && inputs.build_windows &&")
        && !condition.contains("||");
    vec![
        (
            "release.yml's x86_64 Windows leg",
            has_leg("x86_64-pc-windows-msvc"),
        ),
        (
            "release.yml's ARM64 Windows leg",
            has_leg("aarch64-pc-windows-msvc"),
        ),
        (
            "release.yml's Windows build step",
            anywhere(USES_WINDOWS_BUILD),
        ),
        (
            "release-publish.yml's `task scoop-manifest`",
            when_published("scoop-manifest"),
        ),
        (
            "release-publish.yml's `task scoop-publish`",
            when_published("scoop-publish"),
        ),
        (
            "ci.yml's `build-windows-release` on pushes to `main`",
            !dispatch_only,
        ),
    ]
}

fn assert_windows_is_published_everywhere_or_nowhere(
    release: &str,
    publish: &str,
    ci: &str,
    switch: bool,
) {
    let pieces = windows_publishing_pieces(release, publish, ci);
    assert!(
        pieces.iter().all(|(_, on)| *on == switch),
        "{DETECT_RS}'s `WINDOWS_BUILDS_PUBLISHED` is {switch}, and these do not all agree with \
         it: {pieces:#?}\nPublishing Windows builds is one change to all of them; \
         docs/develop/windows.md lists it"
    );
}

/// Scenario: Reads release.yml, release-publish.yml, ci.yml and the program's
/// own switch and checks they agree on whether Windows builds are published:
/// either no Windows leg, no Scoop step and a program that says there is no
/// Windows download, or all of them.
#[test]
fn windows_builds_are_published_everywhere_or_nowhere() {
    assert_windows_is_published_everywhere_or_nowhere(
        &workflow(),
        &publish_workflow(),
        &ci_workflow(),
        windows_builds_published(),
    );
}

/// Scenario: Turns on each piece of Windows publishing without the others, then
/// takes each away from the complete set, and checks every mixture is rejected
/// while nothing and everything are accepted.
#[test]
fn a_partly_published_windows_build_is_rejected() {
    let (release_on, publish_on, ci_on) = published_workflows();
    assert_windows_is_published_everywhere_or_nowhere(&release_on, &publish_on, &ci_on, true);

    let without = |text: &str, piece: &str| replace_once(text, piece, "");
    let release_off = [WINDOWS_AMD64_LEG, WINDOWS_ARM64_LEG, WINDOWS_BUILD_STEP]
        .iter()
        .fold(release_on.clone(), |text, piece| without(&text, piece));
    let publish_off = without(&publish_on, SCOOP_STEPS);
    let dispatch = "github.event_name == 'workflow_dispatch' && inputs.build_windows && needs.changes.outputs.devbox_only != 'true' && needs.changes.outputs.flake_only != 'true'\n";
    let on_main = "github.event_name != 'pull_request' && needs.changes.outputs.devbox_only != 'true' && needs.changes.outputs.flake_only != 'true' && (github.event_name != 'workflow_dispatch' || inputs.build_windows)\n";
    // `build-windows-release`'s condition is the one after its header.
    let header = "  build-windows-release:\n    needs: changes\n    if: ";
    let ci_off = replace_once(
        &ci_on,
        &format!("{header}{on_main}"),
        &format!("{header}{dispatch}"),
    );
    assert_windows_is_published_everywhere_or_nowhere(&release_off, &publish_off, &ci_off, false);

    let mut mixtures: Vec<(String, String, String, String, bool)> = vec![
        (
            "only the switch".into(),
            release_off.clone(),
            publish_off.clone(),
            ci_off.clone(),
            true,
        ),
        (
            "all but the switch".into(),
            release_on.clone(),
            publish_on.clone(),
            ci_on.clone(),
            false,
        ),
        (
            "only the legs".into(),
            with_windows_legs(&release_off),
            publish_off.clone(),
            ci_off.clone(),
            false,
        ),
        (
            "only Scoop".into(),
            release_off.clone(),
            with_scoop_steps(&publish_off),
            ci_off.clone(),
            false,
        ),
        (
            "only CI on `main`".into(),
            release_off.clone(),
            publish_off.clone(),
            replace_once(
                &ci_off,
                &format!("{header}{dispatch}"),
                &format!("{header}{on_main}"),
            ),
            false,
        ),
        (
            "all but the Scoop steps".into(),
            release_on.clone(),
            publish_off.clone(),
            ci_on.clone(),
            true,
        ),
    ];
    for (label, piece) in [
        ("x86_64 leg", WINDOWS_AMD64_LEG),
        ("ARM64 leg", WINDOWS_ARM64_LEG),
        ("build step", WINDOWS_BUILD_STEP),
    ] {
        mixtures.push((
            format!("all but the {label}"),
            without(&release_on, piece),
            publish_on.clone(),
            ci_on.clone(),
            true,
        ));
    }
    for (label, release, publish, ci, switch) in mixtures {
        let rejected = std::panic::catch_unwind(|| {
            assert_windows_is_published_everywhere_or_nowhere(&release, &publish, &ci, switch)
        })
        .is_err();
        assert!(rejected, "accepted: {label}");
    }
}

/// Compares a release matrix with `Platform::cli_asset`. Without `windows`, the
/// two Windows assets are the ones it must not publish.
fn assert_matrix_publishes_cli_assets(release: &str, windows: bool) {
    let assets = upgrade_cli_assets();
    assert_eq!(
        assets.len(),
        CLI_TARGETS.len(),
        "`cli_asset` names a platform this test has no target for: {assets:?}"
    );
    let expected: BTreeMap<String, String> = CLI_TARGETS
        .iter()
        .filter(|(_, target)| windows || !target.contains("-windows-"))
        .map(|(variant, target)| {
            let asset = assets
                .get(*variant)
                .unwrap_or_else(|| panic!("`cli_asset` has no arm for {variant}"));
            (target.to_string(), asset.clone())
        })
        .collect();

    let legs = matrix_legs(release, "build");
    let published: BTreeMap<String, String> = legs
        .iter()
        .map(|leg| {
            (
                leg["target"].clone(),
                format!(
                    "dot-agent-deck-{}{}",
                    leg["artifact_suffix"], leg["binary_ext"]
                ),
            )
        })
        .collect();
    assert_eq!(
        published, expected,
        "release.yml's `build` matrix (left) and {DETECT_RS}'s `cli_asset` (right) disagree: \
         an installed copy would ask for an asset the release does not have"
    );
    assert_eq!(legs.len(), published.len(), "a target is built twice");
}

/// Scenario: Reads release.yml's `build` matrix and `Platform::cli_asset` and
/// checks each target a release publishes is built exactly once under the asset
/// name `dot-agent-deck upgrade` downloads, with nothing extra, as the workflow
/// is and as it will be with Windows builds. The Scoop manifest template names
/// both Windows assets.
#[test]
fn the_cli_matrix_publishes_every_asset_an_upgrade_asks_for() {
    assert_matrix_publishes_cli_assets(&workflow(), windows_builds_published());
    assert_matrix_publishes_cli_assets(&published_workflows().0, true);

    let assets = upgrade_cli_assets();
    let taskfile = read_repo_file("Taskfile.yml");
    for variant in ["WindowsAmd64", "WindowsArm64"] {
        let asset = &assets[variant];
        assert!(
            taskfile.contains(&format!("\"${{BASE_URL}}/{asset}#/dot-agent-deck.exe\"")),
            "Taskfile.yml's Scoop manifest does not download {asset}"
        );
    }
}

/// The one step of `block` that uses the shared Windows build.
fn windows_build_step(what: &str, block: &str) -> String {
    let found: Vec<String> = steps(block)
        .iter()
        .map(|s| step_code(s))
        .filter(|s| step_uses(s) == Some(USES_WINDOWS_BUILD))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "{what} must run `{USES_WINDOWS_BUILD}` exactly once"
    );
    found[0].clone()
}

/// The release's Windows legs and ci.yml's `build-windows-release` are one
/// build. Over text, so it holds for the workflows as they will be.
fn assert_release_and_ci_share_the_windows_build(release_text: &str, ci_text: &str) {
    let windows = |text: &str, job: &str| -> Vec<(String, String)> {
        matrix_legs(text, job)
            .into_iter()
            .filter(|leg| leg["target"].contains("-windows-"))
            .map(|leg| (leg["target"].clone(), leg["os"].clone()))
            .collect()
    };
    let released = windows(release_text, "build");
    assert_eq!(released.len(), 2, "{released:?}");
    assert_eq!(
        released,
        windows(ci_text, "build-windows-release"),
        "ci.yml's `build-windows-release` must build release.yml's Windows legs on the same \
         runners, or it stops predicting them"
    );

    let all = jobs(release_text);
    let build = job(&all, "build");
    let step = windows_build_step("release.yml's `build` job", build);
    assert_eq!(
        step_value(&step, "if").as_deref(),
        Some("runner.os == 'Windows'")
    );
    assert_eq!(
        step_value(&step, "target").as_deref(),
        Some("${{ matrix.target }}")
    );
    assert_eq!(
        step_value(&step, "version").as_deref(),
        Some("${{ needs.prepare.outputs.version }}")
    );
    assert_eq!(
        step_value(&step_code(named_step(build, "Build")), "if").as_deref(),
        Some("${{ !matrix.use_cross && runner.os != 'Windows' }}"),
        "the plain build must leave the Windows legs to the shared action, which checks them"
    );

    let ci = jobs(ci_text);
    let ci_job = ci
        .get("build-windows-release")
        .expect("ci.yml has build-windows-release");
    let step = windows_build_step("ci.yml's `build-windows-release`", ci_job);
    assert_eq!(step_value(&step, "if"), None);
    assert_eq!(
        step_value(&step, "target").as_deref(),
        Some("${{ matrix.target }}")
    );
    let sentinel = step_value(&step, "version").unwrap_or_default();
    assert!(
        sentinel.starts_with("0.0.0-") && sentinel.contains("${{ github.run_id }}"),
        "CI must inject a per-run sentinel version, got `{sentinel}`"
    );
}

/// Scenario: Takes release.yml and ci.yml with Windows builds published and
/// checks the release's `build` job and `build-windows-release` build the same
/// Windows targets on the same runners through the same action, the release
/// with the version it publishes and CI with a per-run sentinel.
#[test]
fn the_release_and_ci_share_the_windows_build_step() {
    let (release, _, ci) = published_workflows();
    assert_release_and_ci_share_the_windows_build(&release, &ci);
}

/// A failed CLI leg stops the release, and with `scoop` the Homebrew formula is
/// published before the Scoop manifest is generated (both in
/// release-publish.yml's `publish` job).
fn assert_cli_release_policy(release: &str, publish: &str, scoop: bool) {
    let all = jobs(release);
    let finalize = job(&all, "finalize");
    assert!(needs(finalize).contains(&"build".to_string()));
    for name in ["build", "finalize"] {
        assert!(
            !code(job(&all, name)).contains("continue-on-error"),
            "`{name}` has a non-fatal step or leg: a release could publish without one of its assets"
        );
    }
    if !scoop {
        return;
    }
    let order: Vec<usize> = [
        "task homebrew-publish",
        "task scoop-manifest",
        "task scoop-publish",
    ]
    .iter()
    .map(|cmd| {
        let publishing = jobs(publish);
        let publish_job = job(&publishing, "publish");
        step_index(&steps(publish_job), cmd, |s| step_code(s).contains(cmd))
    })
    .collect();
    assert!(
        order.is_sorted(),
        "release-publish.yml's publish runs {order:?}"
    );
}

/// Scenario: Reads release.yml and release-publish.yml and checks a failed CLI
/// leg stops the release (`finalize` needs `build`, and nothing in `build` is
/// non-fatal), and that with Windows builds published the Homebrew formula is
/// out before the Scoop manifest is generated, so a manifest that cannot be
/// generated does not hold it back.
#[test]
fn a_failed_cli_leg_stops_the_release_and_scoop_comes_after_homebrew() {
    assert_cli_release_policy(&workflow(), &publish_workflow(), windows_builds_published());
    let (release, publish, _) = published_workflows();
    assert_cli_release_policy(&release, &publish, true);
}

/// The checks on the shared Windows build, over its text so the mutation test
/// can feed it an edited copy.
fn assert_windows_build_action(text: &str) {
    let all_steps = action_steps(text);
    let find = |needle: &str| {
        all_steps
            .iter()
            .position(|s| s.contains(needle))
            .unwrap_or_else(|| panic!("{WINDOWS_BUILD_ACTION} has no step running `{needle}`"))
    };
    let build_at = find("cargo build --release --target \"$TARGET\"");
    let baked_at = find(
        "verify-baked-version.sh \"target/$TARGET/release/dot-agent-deck.exe\" \"$DAD_VERSION\" \"$(git rev-parse HEAD)\"",
    );
    let run_at = find("\"$exe\" --version");
    assert!(build_at < baked_at && build_at < run_at);
    for required in [
        "DAD_VERSION: ${{ inputs.version }}",
        "RUSTC_WRAPPER: \"\"",
        "RUSTFLAGS: -C target-feature=+crt-static",
    ] {
        assert!(
            all_steps[build_at].lines().any(|l| l.trim() == required),
            "{WINDOWS_BUILD_ACTION}'s build step lost `{required}`"
        );
    }
    assert!(
        all_steps[run_at].contains("\"$reported\" != \"dot-agent-deck $DAD_VERSION\""),
        "the binary's own answer must be compared with the injected version"
    );
    for step in &all_steps {
        for key in ["if:", "continue-on-error:"] {
            assert!(
                !step.lines().any(|l| {
                    let l = l.trim();
                    l.strip_prefix("- ").unwrap_or(l).starts_with(key)
                }),
                "{WINDOWS_BUILD_ACTION} sets `{key}`, so a check can be skipped or ignored \
                 while the build stays green.\n{step}"
            );
        }
    }
}

/// Scenario: Reads the Windows build action and checks it builds with the
/// injected version, then both finds that version in the file and runs the file
/// to compare what it reports, with no step that can be skipped or ignored.
#[test]
fn the_windows_build_step_verifies_the_version_by_bytes_and_by_running_it() {
    assert_windows_build_action(&read_repo_file(WINDOWS_BUILD_ACTION));
}

/// Scenario: Feeds the guards above a published release.yml with a Windows leg
/// dropped, an asset renamed, the wrong runner, a non-fatal leg and the shared
/// build replaced, and the action with its checks disabled, and checks each edit
/// is rejected.
#[test]
fn the_windows_release_guards_reject_mutations() {
    let (original, publish, ci) = published_workflows();
    let assets: &dyn Fn(&str) = &|text| assert_matrix_publishes_cli_assets(text, true);
    let shared: &dyn Fn(&str) = &|text| assert_release_and_ci_share_the_windows_build(text, &ci);
    let policy: &dyn Fn(&str) = &|text| assert_cli_release_policy(text, &publish, true);
    let order: &dyn Fn(&str) = &|text| assert_cli_release_policy(&original, text, true);
    for guard in [assets, shared, policy] {
        guard(&original);
    }
    order(&publish);
    type Guard<'a> = &'a dyn Fn(&str);
    let cases: [(&str, String, Guard); 8] = [
        (
            "ARM64 leg dropped",
            replace_once(&original, WINDOWS_ARM64_LEG, ""),
            assets,
        ),
        (
            "x86_64 leg dropped",
            replace_once(&original, WINDOWS_AMD64_LEG, ""),
            assets,
        ),
        (
            "asset renamed",
            replace_once(
                &original,
                "artifact_suffix: windows-arm64",
                "artifact_suffix: windows-aarch64",
            ),
            assets,
        ),
        (
            "extension lost",
            replace_once(
                &original,
                WINDOWS_AMD64_LEG,
                &WINDOWS_AMD64_LEG.replace("\".exe\"", "\"\""),
            ),
            assets,
        ),
        (
            "ARM64 moved to another runner",
            replace_once(&original, "os: windows-11-arm", "os: windows-latest"),
            shared,
        ),
        (
            "shared build dropped",
            replace_once(&original, USES_WINDOWS_BUILD, "./.github/actions/other"),
            shared,
        ),
        (
            "a leg made non-fatal",
            replace_once(
                &original,
                WINDOWS_BUILD_STEP,
                &format!("{WINDOWS_BUILD_STEP}        continue-on-error: true\n"),
            ),
            policy,
        ),
        (
            "Scoop before Homebrew",
            replace_once(
                &replace_once(&publish, SCOOP_STEPS, ""),
                "      - name: Generate Homebrew formula\n",
                &format!("{SCOOP_STEPS}      - name: Generate Homebrew formula\n"),
            ),
            order,
        ),
    ];
    for (label, mutated, guard) in cases {
        let rejected =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| guard(&mutated))).is_err();
        assert!(rejected, "mutation accepted: {label}");
    }

    let action = read_repo_file(WINDOWS_BUILD_ACTION);
    let verify = "    - name: Verify the injected version is baked into the binary\n";
    let run = "    - name: Run the binary and check what it reports\n";
    for (label, mutated) in [
        (
            "byte check skippable",
            replace_once(
                &action,
                verify,
                &format!("{verify}      if: runner.arch == 'X64'\n"),
            ),
        ),
        (
            "run check non-fatal",
            replace_once(
                &action,
                run,
                &format!("{run}      continue-on-error: true\n"),
            ),
        ),
        (
            "static C runtime dropped",
            replace_once(
                &action,
                "        RUSTFLAGS: -C target-feature=+crt-static\n",
                "",
            ),
        ),
    ] {
        let rejected =
            std::panic::catch_unwind(move || assert_windows_build_action(&mutated)).is_err();
        assert!(rejected, "mutation accepted: {label}");
    }
}

const WINDOWS_DESKTOP_ACTION: &str = ".github/actions/windows-desktop-build/action.yml";
const WINDOWS_CONSOLE_ACTION: &str = ".github/actions/windows-console/action.yml";
const USES_WINDOWS_DESKTOP: &str = "./.github/actions/windows-desktop-build";

/// The checks on the Windows installer's build action, over its text so the
/// mutation test can feed it an edited copy.
fn assert_windows_desktop_action(text: &str) {
    let all_steps = action_steps(text);
    let find = |needle: &str| {
        all_steps
            .iter()
            .position(|s| s.contains(needle))
            .unwrap_or_else(|| panic!("{WINDOWS_DESKTOP_ACTION} has no step with `{needle}`"))
    };
    let compiler_at = find("| sha256sum --check --strict");
    let webview_at = find("$signature.Status -ne 'Valid' -or $signer -cne 'Microsoft Corporation'");
    let console_at = find("uses: ./.github/actions/windows-console");
    assert!(
        all_steps[console_at].contains("into: desktop/src-tauri/binaries/conpty"),
        "the console must be fetched to where the build takes it from"
    );
    let build_at = find("pnpm exec tauri build");
    let baked_at = find("verify-baked-version.sh \"$cli\" \"$DAD_VERSION\" \"$sha\"");
    let collect_at = find("dist-desktop/dot-agent-deck-desktop-windows-amd64.exe");
    assert!(
        compiler_at < build_at && webview_at < build_at && console_at < build_at,
        "what the bundler runs or embeds must be checked before it builds"
    );
    let seams_at = find("grep -a -q -F DOT_AGENT_DECK_TEST_WINDOWS_BUILDS_PUBLISHED \"$exe\"");
    assert!(build_at < baked_at && baked_at < collect_at);
    assert!(build_at < seams_at && seams_at < collect_at);
    assert!(
        all_steps[seams_at].contains("if [ \"$found\" != \"$expected\" ]; then"),
        "a build that reads the test-only inputs unasked must fail"
    );
    let (_, input) = text
        .split_once("  test-inputs:\n")
        .unwrap_or_else(|| panic!("{WINDOWS_DESKTOP_ACTION} has no input `test-inputs`"));
    let default = input
        .lines()
        .take_while(|l| l.starts_with("    "))
        .find_map(|l| l.trim().strip_prefix("default: "));
    assert_eq!(
        default,
        Some("\"false\""),
        "a build reads the test-only inputs only where its caller says so"
    );
    assert!(
        all_steps[build_at].contains("if [ \"$TEST_INPUTS\" = true ]; then")
            && all_steps[build_at].matches("e2e").count() == 1,
        "the `e2e` feature must depend on `test-inputs`"
    );
    assert!(
        all_steps[compiler_at].contains("echo \"NSIS_PATH="),
        "without NSIS_PATH the bundler uses whichever makensis the runner has"
    );
    assert!(
        all_steps[collect_at].contains("!= \"$WEBVIEW2_SETUP_SHA256\""),
        "the bootstrapper in the installer must be the one whose signature was checked"
    );
    for required in [
        "DAD_VERSION: ${{ inputs.version }}",
        "RUSTC_WRAPPER: \"\"",
        "RUSTFLAGS: -C target-feature=+crt-static",
        "\"binaries/conpty/conpty.dll\": \"conpty.dll\",",
        "\"binaries/conpty/OpenConsole.exe\": \"OpenConsole.exe\",",
        "\"windows/conpty-LICENSE.txt\": \"conpty-LICENSE.txt\"",
    ] {
        assert!(
            all_steps[build_at].lines().any(|l| l.trim() == required),
            "{WINDOWS_DESKTOP_ACTION}'s build step lost `{required}`"
        );
    }
    for step in &all_steps {
        for key in ["if:", "continue-on-error:"] {
            assert!(
                !step.lines().any(|l| {
                    let l = l.trim();
                    l.strip_prefix("- ").unwrap_or(l).starts_with(key)
                }),
                "{WINDOWS_DESKTOP_ACTION} sets `{key}`, so a check can be skipped or ignored \
                 while the build stays green.\n{step}"
            );
        }
    }
}

/// The checks on the action that fetches Microsoft's console, over its text.
fn assert_windows_console_action(text: &str) {
    let steps = action_steps(text);
    let [fetch] = steps.as_slice() else {
        panic!("{WINDOWS_CONSOLE_ACTION} is one step");
    };
    assert!(
        fetch.contains("if ($hash -ne $env:CONPTY_SHA256) { throw"),
        "the console package must be the pinned one"
    );
    assert!(
        fetch.contains("$signature.Status -ne 'Valid' -or $signedBy -cne 'Microsoft Corporation'"),
        "the console files must be Microsoft's"
    );
    for key in ["if:", "continue-on-error:"] {
        assert!(!fetch.lines().any(|l| l.trim().starts_with(key)));
    }
}

/// The checks on `ci.yml`'s `build-windows-desktop`, over the workflow's text.
fn assert_windows_desktop_job(ci: &str) {
    let all = jobs(ci);
    let block = job(&all, "build-windows-desktop");
    assert!(
        !code(block).contains("continue-on-error"),
        "`build-windows-desktop` has a non-fatal step"
    );
    let steps: Vec<String> = steps(block).iter().map(|s| step_code(s)).collect();
    let builds: Vec<usize> = (0..steps.len())
        .filter(|&i| step_uses(&steps[i]) == Some(USES_WINDOWS_DESKTOP))
        .collect();
    let &[build_at, older_at] = builds.as_slice() else {
        panic!("`build-windows-desktop` must build two installers through {USES_WINDOWS_DESKTOP}");
    };
    // The one that is smoke tested and updated to is what a release would carry.
    assert!(!steps[build_at].contains("test-inputs"));
    assert!(steps[older_at].contains("test-inputs: \"true\""));
    let update_at = step_index(&steps, "windows-desktop-update.ps1", |s| {
        s.contains("./.github/scripts/windows-desktop-update.ps1 -From ")
    });
    assert!(older_at < update_at);
    assert_eq!(step_value(&steps[update_at], "if"), None);
    let smoke_at = step_index(&steps, "windows-desktop-smoke.ps1", |s| {
        s.contains("./.github/scripts/windows-desktop-smoke.ps1 -Installer")
    });
    assert!(build_at < smoke_at && smoke_at < older_at);
    assert_eq!(step_value(&steps[smoke_at], "if"), None);
    assert!(
        code(block)
            .lines()
            .any(|l| l.trim()
                == "INSTALLER_VERSION: 0.0.0-windows-desktop-check.${{ github.run_id }}"),
        "CI must inject a per-run sentinel version"
    );
    // release.yml publishes what `dot-agent-deck-*` and `desktop-bundle-*` match.
    let names: Vec<String> = steps
        .iter()
        .filter(|s| step_uses(s).is_some_and(|u| u.starts_with("actions/upload-artifact@")))
        .map(|s| {
            s.lines()
                .filter_map(|l| l.strip_prefix("          name: "))
                .collect()
        })
        .collect();
    assert_eq!(
        names,
        [
            "ci-windows-desktop-installer-attempt-${{ github.run_attempt }}",
            "ci-windows-desktop-update-test-attempt-${{ github.run_attempt }}",
        ],
        "the installers CI builds must have names no release job downloads"
    );
}

/// Scenario: Reads the action that builds the Windows installer and checks it
/// verifies the installer compiler and the WebView2 bootstrapper before it
/// builds, injects the version and finds it in the bundled CLI, and has no step
/// that can be skipped or ignored.
#[test]
fn the_windows_installer_build_checks_what_it_downloads_and_the_version() {
    assert_windows_desktop_action(&read_repo_file(WINDOWS_DESKTOP_ACTION));
}

/// Scenario: Reads the action that fetches Microsoft's console and checks it
/// takes the pinned package and only files Microsoft signed, in a step that
/// cannot be skipped or ignored.
#[test]
fn the_windows_console_is_the_pinned_one_and_signed() {
    assert_windows_console_action(&read_repo_file(WINDOWS_CONSOLE_ACTION));
}

/// Scenario: Reads ci.yml and checks `build-windows-desktop` builds the
/// installer through the shared action, tries it on the runner, updates an older
/// test build to it, and keeps both under names no release job publishes.
#[test]
fn ci_builds_and_tries_the_windows_installer_and_publishes_nothing() {
    assert_windows_desktop_job(&read_repo_file(".github/workflows/ci.yml"));
}

/// Every file below `dir`.
fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("list {}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_below(&path));
        } else {
            files.push(path);
        }
    }
    files
}

/// The name of the switch that makes a test build offer Windows builds.
const WINDOWS_BUILDS_SEAM: &str = "\"DOT_AGENT_DECK_TEST_WINDOWS_BUILDS_PUBLISHED\"";

/// Whether every use of [`WINDOWS_BUILDS_SEAM`] in `source` follows directly on a
/// `cfg` for the `e2e` feature, and there is one.
fn seam_is_test_only(source: &str) -> bool {
    let lines: Vec<&str> = source.lines().map(str::trim).collect();
    let uses: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].contains(WINDOWS_BUILDS_SEAM))
        .collect();
    !uses.is_empty()
        && uses
            .iter()
            .all(|&i| i > 0 && lines[i - 1] == "#[cfg(feature = \"e2e\")]")
}

/// Scenario: Reads the updater and every workflow and action, and checks that the
/// switch which makes a copy on Windows offer builds before any is published is
/// compiled only with the `e2e` feature, that no other source file reads it, and
/// that nothing but `build-windows-desktop` asks for an app with it.
#[test]
fn only_the_installer_test_can_make_windows_builds_look_published() {
    let detect = read_repo_file("src/self_upgrade/detect.rs");
    assert!(seam_is_test_only(&detect));
    assert!(!seam_is_test_only(&replace_once(
        &detect,
        &format!("    #[cfg(feature = \"e2e\")]\n    if std::env::var_os({WINDOWS_BUILDS_SEAM})"),
        &format!("    if std::env::var_os({WINDOWS_BUILDS_SEAM})"),
    )));

    let root = repo_root();
    let mut readers = Vec::new();
    let mut askers = Vec::new();
    for dir in ["src", "desktop/src-tauri/src", ".github"] {
        for path in files_below(&root.join(dir)) {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let name = path.strip_prefix(&root).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            if name.ends_with(".rs") && text.contains(WINDOWS_BUILDS_SEAM) {
                readers.push(name);
            } else if name.ends_with(".yml") && text.contains("test-inputs:") {
                askers.push(name);
            }
        }
    }
    askers.sort();
    assert_eq!(readers, ["src/self_upgrade/detect.rs"]);
    assert_eq!(askers, [WINDOWS_DESKTOP_ACTION, ".github/workflows/ci.yml"]);
}

/// Scenario: Feeds the two guards above an action without the hash check, the
/// signature check, the pinned compiler or the static C runtime, and a job with
/// a publishable artifact name, a skippable smoke test and its own build, and
/// checks each edit is rejected.
#[test]
fn the_windows_installer_guards_reject_mutations() {
    let action = read_repo_file(WINDOWS_DESKTOP_ACTION);
    let ci = read_repo_file(".github/workflows/ci.yml");
    let build: &dyn Fn(&str) = &assert_windows_desktop_action;
    let job: &dyn Fn(&str) = &assert_windows_desktop_job;
    let console = read_repo_file(WINDOWS_CONSOLE_ACTION);
    let fetch: &dyn Fn(&str) = &assert_windows_console_action;
    let smoke = "      - name: Install, use, reinstall and uninstall it\n";
    let cases = [
        (
            "NSIS unchecked",
            replace_once(&action, "| sha256sum --check --strict", ">/dev/null"),
            build,
        ),
        (
            "NSIS not used",
            replace_once(&action, "echo \"NSIS_PATH=", "echo \"UNUSED="),
            build,
        ),
        (
            "bootstrapper unchecked",
            replace_once(&action, "$signer -cne 'Microsoft Corporation'", "$false"),
            build,
        ),
        (
            "static C runtime dropped",
            replace_once(
                &action,
                "        RUSTFLAGS: -C target-feature=+crt-static\n",
                "",
            ),
            build,
        ),
        (
            "console package unchecked",
            replace_once(&console, "$hash -ne $env:CONPTY_SHA256", "$false"),
            fetch,
        ),
        (
            "console files unsigned",
            replace_once(&console, "$signedBy -cne 'Microsoft Corporation'", "$false"),
            fetch,
        ),
        (
            "console without its licence",
            replace_once(
                &action,
                "\"windows/conpty-LICENSE.txt\": \"conpty-LICENSE.txt\"",
                "",
            ),
            build,
        ),
        (
            "test-only inputs by default",
            replace_once(&action, "default: \"false\"", "default: \"true\""),
            build,
        ),
        (
            "test-only inputs always",
            replace_once(
                &action,
                "        features=()\n",
                "        features=(--features dot-agent-deck/e2e)\n",
            ),
            build,
        ),
        (
            "test-only inputs unchecked",
            replace_once(
                &action,
                "if [ \"$found\" != \"$expected\" ]; then",
                "if false; then",
            ),
            build,
        ),
        (
            "update to a test build",
            replace_once(
                &ci,
                "          version: ${{ env.INSTALLER_VERSION }}\n",
                "          version: ${{ env.INSTALLER_VERSION }}\n          test-inputs: \"true\"\n",
            ),
            job,
        ),
        (
            "update test dropped",
            replace_once(&ci, "windows-desktop-update.ps1 -From", "other.ps1 -From"),
            job,
        ),
        (
            "publishable artifact name",
            replace_once(
                &ci,
                "name: ci-windows-desktop-installer-attempt-",
                "name: desktop-bundle-windows-amd64-",
            ),
            job,
        ),
        (
            "smoke test skippable",
            replace_once(&ci, smoke, &format!("{smoke}        if: false\n")),
            job,
        ),
        (
            "shared build dropped",
            ci.replacen(USES_WINDOWS_DESKTOP, "./.github/actions/other", 1),
            job,
        ),
    ];
    for (label, mutated, guard) in cases {
        let rejected =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| guard(&mutated))).is_err();
        assert!(rejected, "mutation accepted: {label}");
    }
}

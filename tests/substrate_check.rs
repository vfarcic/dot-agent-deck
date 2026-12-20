//! PRD #2662: the Substrate connection check's verdicts, through its pure
//! API: what each failure is reported as (state, message, remedy), how the
//! report orders and totals its pieces, and how the router's answers and TLS
//! failures are classified. No cluster is involved.

use dot_agent_deck::substrate::check::{
    AtespaceFinding, CertificateFinding, CheckPiece, GrantFinding, PieceId, PieceState,
    SubstrateTestReport, atespace_piece, certificate_piece, control_failure, control_pass_message,
    credentials_piece, identity_piece, router_piece, scope_piece, settings_piece, snapshots_piece,
};
use dot_agent_deck::substrate::control::{ControlError, classify_status};
use dot_agent_deck::substrate::router::{
    RouterIdentity, RouterProbe, classify_handshake_error, classify_response, classify_tls_error,
    tls_config,
};
use dot_agent_deck::substrate::settings::SubstrateSettings;
use spec::spec;

dot_agent_deck_test_harness::link!();

/// An image pinned by digest, as the `image` setting requires.
const IMAGE: &str = "registry.example.test/agent@sha256:6a1d6c1e0f4b2c7d8e9f00112233445566778899aabbccddeeff001122334455";

/// Where an installed deck reaches Substrate.
const CONTROL_API: &str = "api.ate-system.svc:443";
const ROUTER: &str = "atenet-router.ate-system.svc:8444";

/// Who the control API says the deck is.
const DECK: &str = "system:serviceaccount:deck-k7m2q4xa:dot-agent-deck";
/// The identity in the router certificate of that deck's pod.
const SPIFFE_ID: &str = "spiffe://cluster.local/ns/deck-k7m2q4xa/sa/dot-agent-deck";

fn failed(piece: &CheckPiece, id: PieceId, message: &str, remedy: &str) {
    assert_eq!(piece.id, id, "{piece:?}");
    assert_eq!(piece.state, PieceState::Fail, "{piece:?}");
    assert!(
        piece.message.contains(message),
        "message {:?} lacks {message:?}",
        piece.message
    );
    let r = piece.remedy.as_deref().expect("a failure carries a remedy");
    assert!(r.contains(remedy), "remedy {r:?} lacks {remedy:?}");
}

/// Scenario: feed each kind of failure the check can meet — missing
/// settings, a control API that refuses the token, a missing atespace, a
/// viewer-only atespace, a router certificate that is not mounted, a router
/// that refuses the identity — and see each reported as a failed piece naming
/// what is wrong and what to do, while the router's reach is always a plain
/// statement.
#[spec("substrate/check/001")]
#[test]
fn check_001_each_failure_names_its_piece_and_remedy() {
    // PRD #2662 M9b: nothing is required, since the installation names the
    // image and the size; a saved value that is not valid still fails.
    assert_eq!(
        settings_piece(&SubstrateSettings::default()).state,
        PieceState::Pass
    );
    let hand_edited =
        dot_agent_deck::substrate::settings::parse("[size]\ncpu = \"lots\"\n").unwrap();
    failed(
        &settings_piece(&hand_edited),
        PieceId::Settings,
        "Not valid: size.cpu",
        "dot-agent-deck substrate set size.cpu",
    );
    let mut complete = SubstrateSettings::default();
    complete.apply("image", IMAGE).unwrap();
    assert_eq!(settings_piece(&complete).state, PieceState::Pass);

    failed(
        &control_failure(&ControlError::Unauthenticated("bad token".into()), "h:1"),
        PieceId::ControlApi,
        "refused the token",
        "check the pod's volumes",
    );
    failed(
        &control_failure(&ControlError::Unreachable("refused".into()), "h:1"),
        PieceId::ControlApi,
        "h:1",
        "the deck's pod can reach it",
    );
    failed(
        &atespace_piece(
            "team-a",
            DECK,
            &AtespaceFinding::Failed(ControlError::NotFound("nope".into())),
        ),
        PieceId::Atespace,
        "no atespace team-a",
        "kubectl ate create atespace team-a",
    );
    failed(
        &atespace_piece(
            "team-a",
            DECK,
            &AtespaceFinding::Found {
                actors: 0,
                editor: false,
            },
        ),
        PieceId::Atespace,
        "lacks the editor role",
        "grant system:serviceaccount:deck-k7m2q4xa:dot-agent-deck the editor role",
    );
    let editor = atespace_piece(
        "team-a",
        DECK,
        &AtespaceFinding::Found {
            actors: 1,
            editor: true,
        },
    );
    assert_eq!(editor.state, PieceState::Pass);
    assert!(editor.message.contains("1 actor now"), "{}", editor.message);
    failed(
        &router_piece(
            "r:1",
            &RouterProbe::IdentityRefused("403".into()),
            Some(SPIFFE_ID),
        ),
        PieceId::Router,
        "refused the deck's identity",
        &format!("must allow the deck's identity ({SPIFFE_ID})"),
    );
    failed(
        &router_piece("r:1", &RouterProbe::IdentityRefused("403".into()), None),
        PieceId::Router,
        "refused the deck's identity",
        "must allow the deck's identity (ate-setup's",
    );
    let accepted = router_piece(
        "r:1",
        &RouterProbe::Accepted {
            status: 200,
            message: "OK".into(),
        },
        Some(SPIFFE_ID),
    );
    assert_eq!(accepted.state, PieceState::Pass);
    assert!(
        accepted.message.contains("not that any actor is reachable"),
        "{}",
        accepted.message
    );
    failed(
        &router_piece(
            "r:1",
            &RouterProbe::Unexpected("it answered 503 (Service Unavailable)".into()),
            Some(SPIFFE_ID),
        ),
        PieceId::Router,
        "did not confirm the deck's identity: it answered 503",
        "CONNECT-TLS listener",
    );

    failed(
        &identity_piece(&Err("/run/deck/router.pem is not there".into())),
        PieceId::RouterIdentity,
        "/run/deck/router.pem is not there.",
        "check the pod's volumes",
    );
    let passed = control_pass_message("h:1", DECK);
    assert!(passed.contains("h:1") && passed.contains(DECK), "{passed}");

    let scope = scope_piece("team-a", Some(SPIFFE_ID));
    assert_eq!(scope.state, PieceState::Info);
    assert!(
        scope.message.contains("every actor in the cluster") && scope.message.contains("team-a")
    );
    assert!(scope.remedy.is_none());

    // gRPC codes map onto the failures above.
    assert!(matches!(
        classify_status(tonic::Code::Unauthenticated, "x"),
        ControlError::Unauthenticated(_)
    ));
    assert!(matches!(
        classify_status(tonic::Code::NotFound, "x"),
        ControlError::NotFound(_)
    ));
    assert!(matches!(
        classify_status(
            tonic::Code::Unavailable,
            "invalid peer certificate: UnknownIssuer"
        ),
        ControlError::Tls(_)
    ));
    assert!(matches!(
        classify_status(tonic::Code::Unavailable, "connection refused"),
        ControlError::Unreachable(_)
    ));
}

/// Scenario: build a report from pieces given out of order, one of them
/// skipped, and see it ordered as the check reaches them and not ok; a
/// report of passes plus the reach statement is ok; the JSON names each piece
/// by its stable id; and the router's HTTP answers and TLS failures are
/// classified as accepted (only the 200 the pinned router answers), identity
/// refused, not confirmed (any other status) or not trusted; a connection
/// closed during the handshake points at the address rather than the
/// identity, and a CA bundle with no certificate is refused.
#[spec("substrate/check/002")]
#[test]
fn check_002_report_order_totals_and_router_classification() {
    let pieces = vec![
        scope_piece("a", None),
        CheckPiece::skipped(PieceId::Router, "Not checked: there is no router identity."),
        settings_piece(&SubstrateSettings::default()),
    ];
    let report = SubstrateTestReport::from_pieces("a".into(), pieces);
    let ids: Vec<PieceId> = report.pieces.iter().map(|p| p.id).collect();
    assert_eq!(
        ids,
        vec![PieceId::Settings, PieceId::Router, PieceId::RouterScope]
    );
    assert!(!report.ok);

    let mut complete = SubstrateSettings::default();
    complete.apply("image", IMAGE).unwrap();
    let good = SubstrateTestReport::from_pieces(
        "a".into(),
        vec![settings_piece(&complete), scope_piece("a", None)],
    );
    assert!(good.ok);
    let json = serde_json::to_value(&good).unwrap();
    assert_eq!(json["pieces"][0]["id"], "settings");
    assert_eq!(json["pieces"][0]["state"], "pass");
    assert_eq!(json["pieces"][1]["id"], "router_scope");
    assert_eq!(json["pieces"][1]["state"], "info");
    let ids: Vec<&str> = PieceId::ALL.iter().map(|p| p.as_str()).collect();
    assert_eq!(
        ids,
        [
            "settings",
            "control_api",
            "atespace",
            "credentials",
            "certificate_requests",
            "router_identity",
            "router",
            "router_scope",
            "snapshots"
        ]
    );

    // What Substrate v1.0.1's router answers the probe once it accepts the
    // identity, measured against the pinned KinD install.
    assert_eq!(
        classify_response("HTTP/1.1 200 OK\r\n\r\n"),
        RouterProbe::Accepted {
            status: 200,
            message: "OK".into()
        }
    );
    // Nothing else proves the identity was accepted: a client error, a
    // listener refusing CONNECT, a server or proxy error.
    for (head, status) in [
        ("HTTP/1.1 400 Bad Request\r\n\r\n", "400"),
        (
            "HTTP/1.1 404 Not Found\r\ncontent-length: 15\r\n\r\nactor not found",
            "404",
        ),
        ("HTTP/1.1 405 Method Not Allowed\r\n\r\n", "405"),
        ("HTTP/1.1 500 Internal Server Error\r\n\r\n", "500"),
        ("HTTP/1.1 502 Bad Gateway\r\n\r\n", "502"),
        ("HTTP/1.1 503 Service Unavailable\r\n\r\n", "503"),
    ] {
        assert!(
            matches!(classify_response(head), RouterProbe::Unexpected(ref m) if m.contains(status)),
            "{head:?} -> {:?}",
            classify_response(head)
        );
    }
    assert!(matches!(
        classify_response("HTTP/1.1 403 Forbidden\r\n\r\nno"),
        RouterProbe::IdentityRefused(_)
    ));
    assert!(matches!(
        classify_response("SSH-2.0-OpenSSH"),
        RouterProbe::Unexpected(_)
    ));
    assert!(matches!(
        classify_tls_error("received fatal alert: CertificateRequired"),
        RouterProbe::IdentityRefused(_)
    ));
    assert!(matches!(
        classify_tls_error("invalid peer certificate: UnknownIssuer"),
        RouterProbe::Tls(_)
    ));
    assert!(matches!(
        classify_handshake_error("tls handshake eof"),
        RouterProbe::Tls(m) if m.contains("CONNECT-TLS listener")
    ));
    assert!(matches!(
        classify_handshake_error("received fatal alert: CertificateRequired"),
        RouterProbe::IdentityRefused(_)
    ));
    assert!(matches!(
        classify_tls_error("unexpected eof"),
        RouterProbe::IdentityRefused(_)
    ));
    let empty = tls_config(b"not a certificate", None).unwrap_err();
    assert!(empty.contains("no certificate"), "{empty}");
}

/// Scenario: read the connection check reports the docs screenshots show
/// (`tests/fixtures/substrate-check-reports.json`: every piece passing, the
/// same with an unexpected router answer, the Credentials line passing and
/// failing beside the Snapshots note, and the Certificate requests warning) and rebuild each piece from the daemon's own verdict functions for the same inputs: each sentence, state
/// and remedy is the one the daemon would answer, so neither client's image
/// shows wording the daemon never writes.
#[spec("substrate/check/005")]
#[test]
fn check_005_the_docs_check_reports_are_the_daemon_s_own_words() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/substrate-check-reports.json")).unwrap();
    let atespace = "deck-k7m2q4xa";
    let mut complete = SubstrateSettings::default();
    complete.apply("image", IMAGE).unwrap();
    let passed = |id, message: String| CheckPiece {
        id,
        state: PieceState::Pass,
        message,
        remedy: None,
    };
    let common = |settings: &SubstrateSettings| {
        vec![
            settings_piece(settings),
            passed(PieceId::ControlApi, control_pass_message(CONTROL_API, DECK)),
            atespace_piece(
                atespace,
                DECK,
                &AtespaceFinding::Found {
                    actors: 0,
                    editor: true,
                },
            ),
            identity_piece(&Ok(RouterIdentity {
                chain: vec![],
                key_pkcs8: vec![],
            })),
            scope_piece(atespace, Some(SPIFFE_ID)),
        ]
    };
    for (name, router_answer, ok) in [
        ("router-pass", "HTTP/1.1 200 OK\r\n\r\n", true),
        ("router-fail", "HTTP/1.1 502 Bad Gateway\r\n\r\n", false),
    ] {
        let mut pieces = common(&complete);
        pieces.push(router_piece(
            ROUTER,
            &classify_response(router_answer),
            Some(SPIFFE_ID),
        ));
        let want = SubstrateTestReport::from_pieces(atespace.into(), pieces);
        assert_eq!(want.ok, ok, "{name}");
        let got: SubstrateTestReport = serde_json::from_value(fixtures[name].clone())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(got, want, "{name} is not what the daemon answers");
    }

    // PRD #2662 M5a: the Anthropic key and the git token named, with their
    // namespace granted to the deck's atespace and not.
    let mut named = complete.clone();
    for (key, value) in [
        ("anthropic_key_secret", "agent-secrets/anthropic/api-key"),
        ("git_token_secret", "agent-secrets/github"),
    ] {
        named.apply(key, value).unwrap();
    }
    for (name, granted, ok) in [
        (
            "credentials-granted",
            vec!["agent-secrets".to_string()],
            true,
        ),
        ("credentials-refused", vec![], false),
    ] {
        let mut pieces = common(&named);
        pieces.push(router_piece(
            ROUTER,
            &classify_response("HTTP/1.1 200 OK\r\n\r\n"),
            Some(SPIFFE_ID),
        ));
        pieces.push(credentials_piece(
            &named,
            atespace,
            &GrantFinding::Allowed(granted),
        ));
        pieces.push(snapshots_piece());
        let want = SubstrateTestReport::from_pieces(atespace.into(), pieces);
        assert_eq!(want.ok, ok, "{name}");
        let got: SubstrateTestReport = serde_json::from_value(fixtures[name].clone())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(got, want, "{name} is not what the daemon answers");
    }

    // PRD #2662 M9b: a deck whose account may request certificates.
    let mut pieces = common(&complete);
    pieces.push(router_piece(
        ROUTER,
        &classify_response("HTTP/1.1 200 OK\r\n\r\n"),
        Some(SPIFFE_ID),
    ));
    pieces.push(certificate_piece(&CertificateFinding::Checked(vec![
        "cluster-wide (CertificateSigningRequests)".into(),
    ])));
    let want = SubstrateTestReport::from_pieces(atespace.into(), pieces);
    let name = "certificates-allowed";
    let got: SubstrateTestReport =
        serde_json::from_value(fixtures[name].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(got, want, "{name} is not what the daemon answers");
}

/// Scenario: run the connection check's Credentials verdict for a deck with no credential Secret named, then with the Anthropic key and the git token named, against a namespace policy that grants the deck's atespace their namespace, one that grants it nothing, one the deck could not read, and a check that never reached the cluster; read the snapshot note; and decode a report holding a piece a later daemon added. The line names each setting, its Secret's place and the agents it serves, never a value; a granted namespace passes, a missing grant fails naming the ConfigMap and the namespace to add, and an unread policy or an unreached cluster is a note saying the deck cannot tell. The snapshot note points at the docs. The later piece decodes as an unknown piece, after the others, and the rest of the report is intact.
#[spec("substrate/check/006")]
#[test]
fn check_006_the_credentials_line_the_snapshot_note_and_a_later_piece() {
    use dot_agent_deck::substrate::check::{
        GrantFinding, NAMESPACE_POLICY, credentials_piece, granted_namespaces, snapshots_piece,
    };
    let atespace = "deck-k7m2q4xa";
    let none = credentials_piece(
        &SubstrateSettings::default(),
        atespace,
        &GrantFinding::Allowed(vec![]),
    );
    assert_eq!(none.id, PieceId::Credentials);
    assert_eq!(none.state, PieceState::Info, "{none:?}");
    assert!(
        none.message.contains("No credential Secret is set"),
        "{none:?}"
    );

    let mut named = SubstrateSettings::default();
    named
        .apply("anthropic_key_secret", "agent-secrets/anthropic/api-key")
        .unwrap();
    named
        .apply("git_token_secret", "agent-secrets/github")
        .unwrap();
    let granted = credentials_piece(
        &named,
        atespace,
        &GrantFinding::Allowed(vec!["agent-secrets".into()]),
    );
    assert_eq!(granted.state, PieceState::Pass, "{granted:?}");
    for part in [
        "anthropic_key_secret (agent-secrets/anthropic/api-key) serves Claude Code and OpenCode",
        "git_token_secret (agent-secrets/github) serves every agent's git and gh",
        "may use Secrets in agent-secrets",
    ] {
        assert!(granted.message.contains(part), "{part:?} in {granted:?}");
    }
    assert!(!granted.message.contains("openai"), "{granted:?}");

    let refused = credentials_piece(
        &named,
        atespace,
        &GrantFinding::Allowed(vec!["other".into()]),
    );
    failed(
        &refused,
        PieceId::Credentials,
        "may not use Secrets in agent-secrets",
        NAMESPACE_POLICY,
    );
    assert!(
        refused.remedy.as_deref().unwrap().contains("agent-secrets"),
        "{refused:?}"
    );

    for (grant, why) in [
        (
            GrantFinding::Unreadable("forbidden".into()),
            "cannot tell whether",
        ),
        (
            GrantFinding::NotChecked("the cluster did not answer".into()),
            "cannot tell whether",
        ),
    ] {
        let note = credentials_piece(&named, atespace, &grant);
        assert_eq!(note.state, PieceState::Info, "{note:?}");
        assert!(note.message.contains(why), "{note:?}");
        assert!(note.message.contains("serves Claude Code"), "{note:?}");
    }

    let policy = format!(
        "policies:\n- atespace: someone-else\n  allowedNamespaces:\n  - elsewhere\n- atespace: {atespace}\n  allowedNamespaces:\n  - agent-secrets\n  - more\n"
    );
    assert_eq!(
        granted_namespaces(&policy, atespace).unwrap(),
        vec!["agent-secrets".to_string(), "more".to_string()]
    );
    assert_eq!(
        granted_namespaces("policies: []\n", atespace).unwrap(),
        Vec::<String>::new()
    );
    assert!(granted_namespaces("policies: [", atespace).is_err());

    let snapshots = snapshots_piece();
    assert_eq!(snapshots.id, PieceId::Snapshots);
    assert_eq!(snapshots.state, PieceState::Info);
    assert!(
        snapshots
            .message
            .contains("dot-agent-deck docs substrate-credentials"),
        "{snapshots:?}"
    );
    assert!(snapshots.remedy.is_none());

    let later: SubstrateTestReport = serde_json::from_value(serde_json::json!({
        "ok": true,
        "atespace": atespace,
        "pieces": [
            {"id": "a_piece_a_later_daemon_added", "state": "info", "message": "later"},
            {"id": "settings", "state": "pass", "message": "Every setting is valid."}
        ]
    }))
    .expect("a report with a later piece decodes");
    assert_eq!(later.pieces[0].id, PieceId::Unknown);
    assert_eq!(later.pieces[1].id, PieceId::Settings);
    let sorted = SubstrateTestReport::from_pieces(atespace.into(), later.pieces);
    assert_eq!(
        sorted.pieces.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![PieceId::Settings, PieceId::Unknown],
        "an unknown piece goes after the known ones"
    );
}

/// Scenario: Run the check's Credentials line for each way Claude Code can sign in. With a subscription and its token Secret named, the line says the token serves Claude Code and the API key OpenCode, and checks the token's namespace like any other; with a subscription and no token Secret, the line fails, says Claude Code agents start without a credential and how to fix it; with an API key and a token Secret named, it notes the token is not used and does not ask for its namespace; and with the token Secret alone under an API key, it says no credential Secret is in use rather than none is set.
#[spec("substrate/creds/008")]
#[test]
fn creds_008_the_check_says_how_claude_code_signs_in() {
    let atespace = "deck-k7m2q4xa";
    let with = |pairs: &[(&str, &str)]| {
        let mut s = SubstrateSettings::default();
        for (k, v) in pairs {
            s.apply(k, v).unwrap();
        }
        s
    };
    let key = ("anthropic_key_secret", "agent-secrets/anthropic/api-key");
    let token = ("claude_token_secret", "claude-secrets/claude/token");
    let subscription = ("claude_sign_in", "subscription");

    let both = with(&[key, token, subscription]);
    let pass = credentials_piece(
        &both,
        atespace,
        &GrantFinding::Allowed(vec!["agent-secrets".into(), "claude-secrets".into()]),
    );
    assert_eq!(pass.state, PieceState::Pass, "{pass:?}");
    for part in [
        "claude_token_secret (claude-secrets/claude/token) serves Claude Code (subscription",
        "whether Anthropic accepts the token is not checked",
        "anthropic_key_secret (agent-secrets/anthropic/api-key) serves OpenCode",
    ] {
        assert!(pass.message.contains(part), "{part:?} in {pass:?}");
    }
    failed(
        &credentials_piece(
            &both,
            atespace,
            &GrantFinding::Allowed(vec!["agent-secrets".into()]),
        ),
        PieceId::Credentials,
        "may not use Secrets in claude-secrets",
        "claude-secrets",
    );

    for settings in [with(&[subscription]), with(&[key, subscription])] {
        failed(
            &credentials_piece(&settings, atespace, &GrantFinding::Allowed(vec![])),
            PieceId::Credentials,
            "claude_token_secret is not set, so Claude Code agents in Substrate start without a credential",
            "claude_token_secret <namespace/secret/key>",
        );
    }

    let unused = credentials_piece(
        &with(&[key, token]),
        atespace,
        &GrantFinding::Allowed(vec!["agent-secrets".into()]),
    );
    assert_eq!(unused.state, PieceState::Pass, "{unused:?}");
    assert!(
        unused
            .message
            .contains("claude_token_secret (claude-secrets/claude/token) is not used"),
        "{unused:?}"
    );
    assert!(
        unused.message.contains("serves Claude Code and OpenCode"),
        "{unused:?}"
    );

    // The token alone under api_key: a Secret is set, but none is in use.
    let only_token = credentials_piece(&with(&[token]), atespace, &GrantFinding::Allowed(vec![]));
    assert_eq!(only_token.state, PieceState::Info, "{only_token:?}");
    assert!(
        only_token
            .message
            .starts_with("No credential Secret is in use,"),
        "{only_token:?}"
    );
    assert!(
        only_token
            .message
            .contains("claude_token_secret (claude-secrets/claude/token) is not used"),
        "{only_token:?}"
    );
}

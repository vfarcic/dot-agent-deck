//! Pure authoring policy and old-daemon client compatibility for Fleet presses.
dot_agent_deck_test_harness::link!();

use dot_agent_deck::agent_cards::{AgentReport, CardBatchMode};
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use dot_agent_deck::daemon_protocol::{
    AttachResponse, CAP_FLEET_VIEW, CAP_HELLO_FOLLOW_ON, CAP_TYPED_PRESSES, PROTOCOL_VERSION,
    bind_attach_listener, read_frame, write_resp,
};
use dot_agent_deck::event::AgentType;
use dot_agent_deck::typed_delivery::{
    Admission, AdmissionFacts, ComposerReading, PressSource, Route, StatusClass, TypedPressRequest,
    WaitReason, admit, route_for, typed_text,
};
use serde_json::{Value, json};
use spec::spec;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

fn message(text: &str) -> PressSource {
    PressSource::FleetMessage {
        dispatcher_pane_id: "p".into(),
        expected_agent_id: "a".into(),
        text: text.into(),
    }
}

/// Scenario: Independently submit matching human text before native hand-over and while another input handler holds a press past its tagged gate. Neither human turn acknowledges the press; reloading the actual pre-fix Pi receiver also must activate exact-text matching so whitespace-distinct human text remains unmatched.
#[test]
#[spec("fleet-view/typed/015")]
fn typed_015_human_text_cannot_acknowledge_a_pending_native_press() {
    let output = std::process::Command::new("node")
        .args([
            "--experimental-strip-types",
            "--test",
            "--test-name-pattern",
            "typed_015",
            "pi-extension/test/inbox-receiver.test.ts",
            "pi-extension/test/inbox.test.ts",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run native press correlation regression with Node");
    assert!(
        output.status.success(),
        "pending native press correlation:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Scenario: An otherwise idle and typeable agent has a temporary failure checking its input box. A press waits with an explicit cannot-check-input reason instead of typing or falling back to inbox delivery; a subsequent proven-empty reading admits it.
#[test]
#[spec("fleet-view/typed/006")]
fn typed_006_transient_probe_failure_waits_with_a_reason() {
    let mut facts = AdmissionFacts {
        status: StatusClass::Idle,
        composer: ComposerReading::CannotCheck,
        may_type: true,
        paste_open: false,
        behind_earlier: false,
    };
    assert_eq!(admit(&facts), Admission::Wait(WaitReason::CannotCheckInput));
    facts.composer = ComposerReading::ProvenEmpty;
    assert_eq!(admit(&facts), Admission::Type);
}

/// Scenario: Resolve delivery for Devin and unidentified agents, which lack an input signal or a native user-turn integration. They use the inbox route instead of waiting forever, while agents with a usable input-box signal use typing.
#[test]
#[spec("fleet-view/typed/006")]
fn typed_006_agents_without_an_input_signal_use_the_inbox() {
    for agent in [Some(AgentType::Devin), Some(AgentType::None), None] {
        assert_eq!(route_for(agent.clone()), Route::Inbox, "agent {agent:?}");
    }
    for agent in [
        AgentType::ClaudeCode,
        AgentType::Codex,
        AgentType::Antigravity,
    ] {
        assert_eq!(
            route_for(Some(agent.clone())),
            Route::Typed,
            "agent {agent:?}"
        );
    }
}

fn view(text: &str) -> Value {
    json!([
        {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":dot_agent_deck::fleet_view::CATALOG_ID}},
        {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["go"]},
            {"id":"go","component":"PromptButton","agent":"dispatcher","text":text}
        ]}},
        {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":"2026-12-01T00:00:00Z"}}
    ])
}

/// Scenario: Compose Fleet buttons beginning with slash, bang and hash after whitespace. The validator rejects each and names its component, while ordinary button text remains publishable.
#[test]
#[spec("fleet-view/typed/007")]
fn typed_007_fleet_compose_refuses_agent_written_commands() {
    assert!(
        dot_agent_deck::fleet_view::validate_view(
            &serde_json::to_vec(&view("Merge #2620")).unwrap()
        )
        .is_ok()
    );
    for text in ["/prd-next", "  !touch sentinel", "\n#remember this"] {
        let result =
            dot_agent_deck::fleet_view::validate_view(&serde_json::to_vec(&view(text)).unwrap());
        assert!(
            result.is_err(),
            "agent-written PromptButton command must be refused: {text:?}"
        );
        let reasons = result.err().unwrap();
        assert!(
            reasons
                .iter()
                .any(|r| r.component_id.as_deref() == Some("go")),
            "refusal must name the component: {reasons:?}"
        );
    }
}

/// Scenario: Publish custom card suggestions whose prompts begin with slash, bang or hash after whitespace. Both the CLI schema validator and the resolved-catalog validator reject them with an action-specific reason, and accept a normal suggestion.
#[test]
#[spec("fleet-view/typed/007")]
fn typed_007_card_publish_refuses_agent_written_commands() {
    let catalog = dot_agent_deck::card_catalog::resolve(None);
    let report = |text| {
        AgentReport::parse_json(
            &json!({"actions":[
                {"name":"typed-go","label":"Go ahead","prompt":text}
            ]})
            .to_string(),
        )
        .unwrap()
    };
    assert!(report("Merge #2620").validate_schema().is_ok());
    assert!(report("Merge #2620").validate(&catalog).is_ok());
    for text in ["/prd-next", "  !touch sentinel", "\n#remember this"] {
        let r = report(text);
        for result in [r.validate_schema(), r.validate(&catalog)] {
            assert!(
                result.is_err(),
                "agent-written card command must be refused: {text:?}"
            );
            let reason = result.unwrap_err().message;
            assert!(
                reason.contains("typed-go"),
                "action-specific reason: {reason}"
            );
        }
    }
}

/// Scenario: Type slash, bang and hash messages in Fleet's message field. The typed body preserves their leading characters and whitespace exactly, appending only the updated-view line, without the inbox's message marker.
#[test]
#[spec("fleet-view/typed/007")]
fn typed_007_user_written_commands_keep_their_exact_text() {
    for shown in ["/prd-next", "  !touch sentinel", "\n#remember this"] {
        assert_eq!(
            typed_text(&message(shown), shown),
            format!(
                "{shown}\nAnswer in your fleet view: at once, update the section it concerns with dot-agent-deck fleet send --sections <path> (a view without a page: --file), and keep it current as you progress; for a press, write a short line such as Working on ... next to its button, never in it, and leave the button as it is: the deck shows the press's state on the button. Answer a message with dot-agent-deck fleet send --reply <text> as well."
            )
        );
    }
}

static BIND: Mutex<()> = Mutex::new(());

/// Numbers each Windows pipe name this file binds, so no two collide.
static PIPES: AtomicUsize = AtomicUsize::new(0);

/// Scenario: Connect the typed press, batch and cancel clients to a daemon advertising various capability combinations. Unless Hello has both typed-presses and hello-follow-on, each client returns Unsupported without sending a command; with both it sends exactly one and decodes the answer.
#[test]
#[spec("fleet-view/typed/008")]
fn typed_008_clients_withhold_new_verbs_from_old_daemons() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            for capabilities in [
                None,
                Some(vec![CAP_TYPED_PRESSES]),
                Some(vec![CAP_FLEET_VIEW, CAP_HELLO_FOLLOW_ON]),
                Some(vec![CAP_TYPED_PRESSES, CAP_HELLO_FOLLOW_ON]),
            ] {
                let supported = capabilities.as_ref().is_some_and(|caps| {
                    caps.contains(&CAP_TYPED_PRESSES) && caps.contains(&CAP_HELLO_FOLLOW_ON)
                });
                for method in 0..3 {
                    let (dir, path, listener) = {
                        let _lock = BIND.lock().unwrap();
                        let dir = common::harness_tempdir().unwrap();
                        // A Windows endpoint is a named pipe, not a file.
                        let path = if cfg!(windows) {
                            std::path::PathBuf::from(format!(
                                r"\\.\pipe\dad-typed-008-{}-{}",
                                std::process::id(),
                                PIPES.fetch_add(1, Ordering::Relaxed)
                            ))
                        } else {
                            dir.path().join("typed.sock")
                        };
                        let listener = bind_attach_listener(&path).unwrap();
                        (dir, path, listener)
                    };
                    let commands = Arc::new(AtomicUsize::new(0));
                    let counted = commands.clone();
                    let advertised = capabilities.clone();
                    let (stop, mut stopped) = tokio::sync::oneshot::channel();
                    let server = tokio::spawn(async move {
                        loop {
                            // Instance-bound card clients first learn capabilities
                            // on one connection, then admit the command's own Hello.
                            let mut stream = tokio::select! {
                                connection = listener.accept() => connection.unwrap(),
                                _ = &mut stopped => break,
                            };
                            let (_, hello) = read_frame(&mut stream).await.unwrap().unwrap();
                            assert_eq!(
                                serde_json::from_slice::<Value>(&hello).unwrap()["op"],
                                "hello"
                            );
                            write_resp(
                                &mut stream,
                                &AttachResponse {
                                    capabilities: advertised
                                        .clone()
                                        .map(|caps| caps.into_iter().map(str::to_owned).collect()),
                                    instance_id: Some("typed-instance".into()),
                                    ..AttachResponse::hello(PROTOCOL_VERSION)
                                },
                            )
                            .await
                            .unwrap();
                            if let Ok(Some((_, payload))) = read_frame(&mut stream).await {
                                counted.fetch_add(1, Ordering::SeqCst);
                                let op = serde_json::from_slice::<Value>(&payload).unwrap()["op"]
                                    .as_str()
                                    .unwrap()
                                    .to_owned();
                                assert_eq!(
                                    op,
                                    [
                                        "typed-press",
                                        "typed-card-action-batch",
                                        "cancel-typed-press"
                                    ][method]
                                );
                                let mut reply = AttachResponse::ok();
                                if method == 1 {
                                    reply.card_action_batch =
                                        Some(dot_agent_deck::agent_cards::CardBatchResult {
                                            request_id: "r".into(),
                                            entries: vec![],
                                        });
                                } else {
                                    reply.typed_press =
                                        Some(dot_agent_deck::typed_delivery::TypedPressResult {
                                            request_id: "r".into(),
                                            outcome: "accepted".into(),
                                            delivery_id: Some("t-1".into()),
                                            ..Default::default()
                                        });
                                }
                                write_resp(&mut stream, &reply).await.unwrap();
                            }
                        }
                    });
                    let client = DaemonClient::new(path);
                    let answered = match method {
                        0 => matches!(
                            client
                                .typed_press(&TypedPressRequest {
                                    request_id: "r".into(),
                                    press: message("hi")
                                })
                                .await
                                .unwrap(),
                            GatedQuery::Answered(_)
                        ),
                        1 => matches!(
                            client
                                .typed_card_action_batch(
                                    "typed-instance",
                                    CardBatchMode::Preview,
                                    "go",
                                    "r",
                                    vec![]
                                )
                                .await
                                .unwrap(),
                            GatedQuery::Answered(_)
                        ),
                        _ => matches!(
                            client.cancel_typed_press("t-1").await.unwrap(),
                            GatedQuery::Answered(_)
                        ),
                    };
                    stop.send(()).unwrap();
                    server.await.unwrap();
                    assert_eq!(
                        answered, supported,
                        "capabilities {capabilities:?}; method {method}"
                    );
                    assert_eq!(commands.load(Ordering::SeqCst), usize::from(supported));
                    drop(dir);
                }
            }
        });
}

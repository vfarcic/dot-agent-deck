use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use spec::spec;

use crate::action::{Action, Field, FileChange, MAX_ACTION_BYTES, What};
use crate::envelope::{self, KeyRecord, Notice, OpenError};
use crate::message::{
    Agents, Answerable, Ask, BadRequest, Event, FromDeck, Question, Request, Role, read_answer,
    write_answer, write_event, write_request,
};
use crate::qr::{self, PairingCode, QrError, Reach};
use crate::refusal::{Code, Refusal};
use crate::signing::{AllowOnce, Pair, Send, Session};
use crate::value::{
    AgentToken, Bytes, Chars, Instance, Number, Point, QuestionId, Secret, Signature,
};
use crate::version::{Update, choose};
use crate::{message, wire};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/v1")
}

fn example(path: &str) -> Value {
    let text = std::fs::read(fixtures().join(path)).expect(path);
    serde_json::from_slice(&text).expect(path)
}

/// The examples in one directory, by name.
fn examples(directory: &str) -> BTreeMap<String, Value> {
    std::fs::read_dir(fixtures().join(directory))
        .expect(directory)
        .map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let value = example(&format!("{directory}/{name}"));
            (name.trim_end_matches(".json").to_string(), value)
        })
        .collect()
}

/// A written message as JSON, after checking the length in front of it.
fn body(written: &[u8]) -> Value {
    let (length, body) = written.split_first_chunk().unwrap();
    assert_eq!(wire::length(*length, usize::MAX), Ok(body.len()));
    serde_json::from_slice(body).unwrap()
}

fn hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2));
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn bytes<const N: usize>(value: &Value) -> [u8; N] {
    hex(value.as_str().unwrap()).try_into().unwrap()
}

fn number(value: u64) -> Number {
    Number::new(value).unwrap()
}

fn rewrite_request(request: &Request, id: Number) -> Vec<u8> {
    macro_rules! each {
        ($($name:ident)*) => { match request { $(Request::$name(r) => write_request(id, r),)* } };
    }
    each!(Hello Pair ListAgents Watch OpenAgent AskChallenge Confirm SendPrompt Press RefreshBrief
        Answer AllowOnce Cancel ActionStatus PushRegister NotificationKeyStored PushSettings)
    .unwrap()
}

/// Reads an answer to the request that `name` starts with and writes it again,
/// or `None` when it cannot be read.
fn reread_answer(name: &str, json: &Value) -> Option<Value> {
    fn inner<A: DeserializeOwned + serde::Serialize + message::Check>(
        json: &Value,
    ) -> Option<Value> {
        let text = serde_json::to_vec(json).unwrap();
        let Ok(FromDeck::Answer { id, result: Ok(ok) }) = FromDeck::read(&text) else {
            return None;
        };
        let answer = read_answer::<A>(&ok).ok()?;
        Some(body(&write_answer(id, Ok(&answer)).unwrap()))
    }
    macro_rules! by_name {
        ($($request:ident)*) => {
            match name {
                $(n if n.starts_with(message::$request::OP) => {
                    inner::<<message::$request as Ask>::Answer>(json)
                })*
                _ => panic!("an example of no request: {name}"),
            }
        };
    }
    by_name!(Hello Pair ListAgents Watch OpenAgent AskChallenge Confirm SendPrompt Press
        RefreshBrief Answer AllowOnce Cancel ActionStatus PushRegister NotificationKeyStored
        PushSettings)
}

/// Copies of `json`, each with one of the values inside it set to `null`.
fn with_a_null(json: &Value) -> Vec<Value> {
    let inside: Vec<String> = match json {
        Value::Object(fields) => fields.keys().cloned().collect(),
        Value::Array(items) => (0..items.len()).map(|i| i.to_string()).collect(),
        _ => vec![],
    };
    let mut copies = vec![];
    for key in inside {
        let at = format!("/{}", key.replace('~', "~0").replace('/', "~1"));
        let value = json.pointer(&at).unwrap();
        for changed in with_a_null(value).into_iter().chain([Value::Null]) {
            let mut copy = json.clone();
            *copy.pointer_mut(&at).unwrap() = changed;
            copies.push(copy);
        }
    }
    copies
}

/// Scenario: reads every version 1 example with the types of this crate and writes it again, which has to give the same JSON, and compares each file with its recorded checksum. Every request, its answer, and every event has an example, so a changed field, name or spelling shows here.
#[spec("phone/contract/001")]
#[test]
fn contract_001_each_v1_example_reads_and_writes_the_same() {
    use sha2::Digest as _;

    let requests = examples("request");
    for op in Request::OPS {
        assert!(requests.contains_key(*op), "no example of the request {op}");
    }
    for (name, json) in &requests {
        let (id, request) = Request::read(&serde_json::to_vec(json).unwrap()).expect(name);
        assert_eq!(&body(&rewrite_request(&request, id)), json, "{name}");
    }

    let answers = examples("answer");
    for (name, json) in &answers {
        assert_eq!(reread_answer(name, json).as_ref(), Some(json), "{name}");
    }
    for op in Request::OPS {
        assert!(
            answers.keys().any(|name| name.starts_with(op)),
            "no example of an answer to {op}"
        );
    }

    let events = examples("event");
    for (name, json) in &events {
        let Ok(FromDeck::Event(event)) = FromDeck::read(&serde_json::to_vec(json).unwrap()) else {
            panic!("not an event: {name}");
        };
        assert_eq!(&body(&write_event(&event).unwrap()), json, "{name}");
    }
    for name in Event::NAMES {
        assert!(
            events.values().any(|json| json["event"] == *name),
            "no example of the event {name}"
        );
    }

    for (name, json) in &examples("refusal") {
        let Ok(FromDeck::Answer {
            id,
            result: Err(refusal),
        }) = FromDeck::read(&serde_json::to_vec(json).unwrap())
        else {
            panic!("not a refusal: {name}");
        };
        let again = write_answer::<Agents>(id, Err(&refusal)).unwrap();
        assert_eq!(&body(&again), json, "{name}");
    }

    let recorded = std::fs::read_to_string(fixtures().join("SHA256SUMS")).unwrap();
    let mut count = 0;
    for line in recorded.lines() {
        let (sum, file) = line.split_once("  ").unwrap();
        let content = std::fs::read(fixtures().join(file)).expect(file);
        assert_eq!(
            sha2::Sha256::digest(&content).as_slice(),
            hex(sum),
            "{file} was changed: version 1 is fixed, and a new optional field gets a new example"
        );
        count += 1;
    }
    let files: usize = ["request", "answer", "event", "refusal", "bytes"]
        .iter()
        .map(|directory| examples(directory).len())
        .sum();
    assert_eq!(count, files, "an example is missing from SHA256SUMS");
}

/// Scenario: reads messages with an unknown field, event, word and request, as a newer build may send them. The field and the event are ignored, the word reads as unknown, and the request is refused by name with its number.
#[spec("phone/contract/001")]
#[test]
fn contract_001_additions_of_a_newer_build_do_no_harm() {
    let read = |json: Value| Request::read(&serde_json::to_vec(&json).unwrap());
    assert!(read(json!({"id": 1, "op": "cancel", "number": 3, "new": [1]})).is_ok());
    assert_eq!(
        read(json!({"id": 9, "op": "fly"})).unwrap_err(),
        BadRequest {
            id: Some(number(9)),
            code: Code::UnknownRequest
        }
    );
    let event = br#"{"event": "moon_phase", "phase": 3}"#;
    assert!(matches!(FromDeck::read(event), Ok(FromDeck::UnknownEvent)));
    let refusal: Refusal = serde_json::from_str(r#"{"code": "too_windy"}"#).unwrap();
    assert_eq!(refusal.code, Code::Unknown);
    let status: message::Status = serde_json::from_str(r#""dreaming""#).unwrap();
    assert_eq!(status, message::Status::Unknown);
}

/// Scenario: a phone and a deck list different versions. They choose the highest that both have, whatever the order, and never one that was found insecure.
#[spec("phone/contract/002")]
#[test]
fn contract_002_the_highest_common_version_is_chosen() {
    assert_eq!(choose(&[1], &[1], &[]), Ok(1));
    assert_eq!(choose(&[1, 3, 2], &[2, 1], &[]), Ok(2));
    assert_eq!(choose(&[2, 1], &[1, 2, 3], &[]), Ok(2));
    assert_eq!(choose(&[1, 2], &[1, 2], &[2]), Ok(1));
}

/// Scenario: a phone and a deck have no version in common, or only an insecure one. The refusal lists the deck's versions and the insecure ones, and names the side that has to update.
#[spec("phone/contract/003")]
#[test]
fn contract_003_without_a_common_version_the_answer_says_who_updates() {
    let refusal = |phone: &[u32], deck: &[u32], insecure: &[u32]| {
        let refusal = Refusal::from(choose(phone, deck, insecure).unwrap_err());
        assert_eq!(refusal.code, Code::VersionUnsupported);
        let detail = refusal.detail.unwrap();
        (
            detail.deck_versions.unwrap(),
            detail.refused.unwrap(),
            detail.update.unwrap(),
        )
    };
    assert_eq!(
        refusal(&[1], &[2, 3], &[]),
        (vec![2, 3], vec![], Update::App)
    );
    assert_eq!(
        refusal(&[4], &[2, 3], &[]),
        (vec![2, 3], vec![], Update::Deck)
    );
    assert_eq!(
        refusal(&[1], &[1, 2], &[1]),
        (vec![2], vec![1], Update::App)
    );
}

fn code(reach: Reach) -> PairingCode {
    PairingCode {
        deck_key: Bytes([7; 32]),
        endpoint: Bytes([9; 32]),
        secret: Secret::new([200; 16]),
        reach,
    }
}

fn address(text: &str) -> IpAddr {
    text.parse().unwrap()
}

/// How many characters a code of version 6 and level L holds in alphanumeric
/// mode (ISO/IEC 18004, table 7).
const DRAWN_CHARACTERS: usize = 195;

/// Scenario: writes pairing codes for a relay and for direct addresses, up to the longest that fit the drawn size, and reads each back with every value the same. A code of a kind this app does not know asks the person to update it.
#[spec("phone/contract/005")]
#[test]
fn contract_005_codes_read_back_exactly_and_fit() {
    let four = ["10.0.0.1", "10.0.0.2", "10.0.0.3", "10.0.0.4"].map(address);
    let mixed = ["fd00::1", "fd00::2", "10.0.0.1"].map(address);
    for (reach, fits) in [
        (Reach::Relay("https://r.example/".into()), true),
        (Reach::Relay("r".repeat(qr::MAX_DRAWN_BYTES)), true),
        (Reach::Relay("r".repeat(qr::MAX_RELAY_BYTES)), false),
        (
            Reach::Direct {
                port: 47821,
                addresses: four.to_vec(),
            },
            true,
        ),
        (
            Reach::Direct {
                port: 1,
                addresses: mixed.to_vec(),
            },
            true,
        ),
    ] {
        let written = code(reach.clone()).to_text().unwrap();
        assert_eq!(written.len() <= DRAWN_CHARACTERS, fits, "{reach:?}");
        let read = PairingCode::from_text(&written).unwrap();
        assert_eq!(read.reach, reach);
        assert_eq!(read.deck_key, Bytes([7; 32]));
        assert_eq!(read.endpoint, Bytes([9; 32]));
        assert_eq!(read.secret.expose(), &[200; 16]);
    }

    for reach in [
        Reach::Relay(String::new()),
        Reach::Relay("r".repeat(qr::MAX_RELAY_BYTES + 1)),
        Reach::Relay("https://r.example/ x".into()),
        Reach::Direct {
            port: 0,
            addresses: four.to_vec(),
        },
        Reach::Direct {
            port: 1,
            addresses: vec![],
        },
        Reach::Direct {
            port: 1,
            addresses: ["fd00::1", "fd00::2", "fd00::3"].map(address).to_vec(),
        },
    ] {
        assert_eq!(code(reach).to_text().unwrap_err(), QrError::Address);
    }

    let many = ["fd00::1", "fd00::2", "10.0.0.1", "10.0.0.2"].map(address);
    assert_eq!(qr::fitting(&many), &many[..3]);
    assert_eq!(qr::fitting(&four), &four);
    assert!(qr::fitting(&[]).is_empty());

    let newer = format!("DOTDECK1:{}", qr::base45_encode(&[3, 1, 2]));
    assert_eq!(
        PairingCode::from_text(&newer).unwrap_err(),
        QrError::UpdateApp
    );
    assert_eq!(
        QrError::UpdateApp.to_string(),
        "update DOT Deck on this phone"
    );
}

/// Scenario: cuts a pairing code at every length, adds bytes to it, and changes its start and its characters. None is read as a code.
#[spec("phone/contract/006")]
#[test]
fn contract_006_a_damaged_code_is_refused() {
    // RFC 9285, sections 4.3, 4.4 and 6.
    for (plain, encoded) in [
        ("AB", "BB8"),
        ("Hello!!", "%69 VD92EX0"),
        ("base-45", "UJCLQE7W581"),
        ("ietf!", "QED8WEX0"),
    ] {
        assert_eq!(qr::base45_encode(plain.as_bytes()), encoded);
        assert_eq!(qr::base45_decode(encoded).unwrap(), plain.as_bytes());
    }
    assert_eq!(qr::base45_decode("FGW"), Some(vec![255, 255]));
    for wrong in ["GGW", ":::", "bb8", "BB8B", "BB\u{e9}", "::"] {
        assert_eq!(qr::base45_decode(wrong), None, "{wrong}");
    }

    let direct = code(Reach::Direct {
        port: 47821,
        addresses: vec![address("10.0.0.1")],
    });
    let text = direct.to_text().unwrap();
    for end in 0..text.len() {
        assert!(
            PairingCode::from_text(&text[..end]).is_err(),
            "cut at {end}"
        );
    }
    for start in [
        "dotdeck1:",
        "DOTDECK2:",
        "https://example.com/DOTDECK1:",
        "",
    ] {
        let other = text.replacen("DOTDECK1:", start, 1);
        assert_eq!(
            PairingCode::from_text(&other).unwrap_err(),
            QrError::NotACode
        );
    }

    let whole = qr::base45_decode(&text["DOTDECK1:".len()..]).unwrap();
    let damaged = |bytes: Vec<u8>| {
        let text = format!("DOTDECK1:{}", qr::base45_encode(&bytes));
        assert_eq!(
            PairingCode::from_text(&text).unwrap_err(),
            QrError::Damaged,
            "{bytes:?}"
        );
    };
    damaged([&whole[..], &[0]].concat());
    damaged([&whole[..], &[4, 1, 2, 3]].concat());
    // No address, no port, and five addresses.
    damaged(whole[..83].to_vec());
    damaged([&whole[..81], &[0, 0], &whole[83..]].concat());
    damaged([&whole[..], &whole[83..].repeat(4)].concat());
    // A relay address that is missing, too long, or not printable.
    let relay = |address: &[u8]| [&[1], &whole[1..81], address].concat();
    damaged(relay(b""));
    damaged(relay(&[b'r'; qr::MAX_RELAY_BYTES + 1]));
    damaged(relay(b"https://r.example/\n"));
    damaged(relay("https://r\u{e9}.example/".as_bytes()));
}

fn command(text: &str) -> Action {
    let what = What::Command(text.into());
    Action::new("Bash".into(), Some("/w".into()), what, vec![]).unwrap()
}

fn files(files: &[(&str, Option<&str>, Option<&str>)]) -> Action {
    let files = files
        .iter()
        .map(|(path, old, new)| FileChange {
            path: path.to_string(),
            old: old.map(String::from),
            new: new.map(String::from),
        })
        .collect();
    Action::new("Edit".into(), Some("/w".into()), What::Files(files), vec![]).unwrap()
}

fn other(directory: Option<&str>, fields: &[(&str, &str)]) -> Action {
    let fields = fields
        .iter()
        .map(|(name, value)| Field {
            name: name.to_string(),
            value: value.to_string(),
        })
        .collect();
    Action::new("T".into(), directory.map(String::from), What::Other, fields).unwrap()
}

fn all_differ(actions: &[Action]) {
    for (i, a) in actions.iter().enumerate() {
        for b in &actions[i + 1..] {
            assert_ne!(a.digest(), b.digest(), "{a:?} and {b:?}");
        }
    }
}

/// Scenario: makes actions whose texts look the same on a screen but are not: another alphabet's letter, a character that shows nothing, other line ends, other blanks. Each has its own digest.
#[spec("phone/contract/007")]
#[test]
fn contract_007_texts_that_look_alike_have_different_digests() {
    all_differ(&[
        command("rm a"),
        command("rm \u{430}"),
        command("rm a\u{200b}"),
        command("rm a "),
        command("rm\u{a0}a"),
        command("rm a\n"),
        command("rm a\r\n"),
        command("rm \u{e9}"),
        command("rm e\u{301}"),
        command("RM a"),
    ]);
}

/// Scenario: makes pairs of actions that hold the same text and differ only in where one part ends and the next begins, or in whether a part is empty or missing. Each has its own digest, and an action that is not whole cannot be made at all.
#[spec("phone/contract/008")]
#[test]
fn contract_008_a_moved_boundary_changes_the_digest() {
    all_differ(&[
        // Old and new text, path and content, one file and two.
        files(&[("/a", Some("xy"), Some("z"))]),
        files(&[("/a", Some("x"), Some("yz"))]),
        files(&[("/a", None, Some("xyz"))]),
        files(&[("/a", Some("xyz"), None)]),
        files(&[("/ax", None, Some("yz"))]),
        files(&[("/a", None, Some("x")), ("/b", None, Some("y"))]),
        files(&[("/b", None, Some("y")), ("/a", None, Some("x"))]),
        files(&[("/a", None, Some("x/by"))]),
        // Empty is not missing.
        files(&[("/a", Some(""), Some("xyz"))]),
        files(&[("/a", Some("xyz"), Some(""))]),
    ]);
    all_differ(&[
        other(None, &[("ab", "c")]),
        other(None, &[("a", "bc")]),
        other(None, &[("abc", "")]),
        other(None, &[("", "abc")]),
        other(None, &[("a", "b"), ("c", "")]),
        other(None, &[("c", ""), ("a", "b")]),
        other(Some(""), &[("ab", "c")]),
        other(None, &[]),
    ]);
    let dialog = |title: &str, message: Option<&str>| {
        let what = What::Dialog {
            title: title.into(),
            message: message.map(String::from),
        };
        Action::new("T".into(), None, what, vec![]).unwrap()
    };
    all_differ(&[
        dialog("ab", Some("c")),
        dialog("a", Some("bc")),
        dialog("abc", None),
        dialog("abc", Some("")),
        other(None, &[]),
    ]);
    // The same text as another kind, in the tool's name, in the directory.
    let what = || What::Command("x".into());
    all_differ(&[
        Action::new("ab".into(), Some("/c".into()), what(), vec![]).unwrap(),
        Action::new("a".into(), Some("b/c".into()), what(), vec![]).unwrap(),
        Action::new(
            "ab".into(),
            Some("/".into()),
            What::Command("cx".into()),
            vec![],
        )
        .unwrap(),
        Action::new(
            "ab".into(),
            Some("/c".into()),
            What::Dialog {
                title: "x".into(),
                message: None,
            },
            vec![],
        )
        .unwrap(),
    ]);

    let new = |directory: Option<&str>, what| {
        Action::new("T".into(), directory.map(String::from), what, vec![])
    };
    let change = |path: &str, new: Option<&str>| {
        What::Files(vec![FileChange {
            path: path.into(),
            old: None,
            new: new.map(String::from),
        }])
    };
    assert!(new(None, What::Command("x".into())).is_err());
    assert!(new(None, change("a", Some("x"))).is_err());
    assert!(new(None, change("/a", Some("x"))).is_ok());
    assert!(new(Some("/w"), change("/a", None)).is_err());
    assert!(new(Some("/w"), What::Files(vec![])).is_err());
    assert!(new(Some("/w"), What::Command("x".repeat(MAX_ACTION_BYTES))).is_err());
    assert!(new(Some("/w"), What::Command("x".repeat(MAX_ACTION_BYTES - 64))).is_ok());
    // JSON with a part that belongs to another kind, which the digest would
    // leave out.
    let mut json = example("bytes/action_command.json")["action"].clone();
    assert!(serde_json::from_value::<Action>(json.clone()).is_ok());
    json["message"] = json!("harmless");
    assert!(serde_json::from_value::<Action>(json).is_err());
}

/// Scenario: a permission question reaches the phone. It offers Allow once only if the digest it computes from the action it shows is the one the deck sent, the question can be answered here, and exactly one option allows once.
#[spec("phone/contract/008")]
#[test]
fn contract_008_the_phone_signs_only_the_digest_of_what_it_shows() {
    let json = example("event/question_changed.json")["question"].clone();
    let question: Question = serde_json::from_value(json).unwrap();
    let digest = question.digest_to_allow().expect("offered");
    assert_eq!(digest, question.action.as_ref().unwrap().digest());

    let refused = |change: &dyn Fn(&mut Question)| {
        let mut question = question.clone();
        change(&mut question);
        assert_eq!(question.digest_to_allow(), None);
    };
    refused(&|q| q.action_digest = Some(Bytes([1; 32])));
    refused(&|q| q.action = Some(command("ls")));
    refused(&|q| q.action_digest = None);
    refused(&|q| q.action = None);
    refused(&|q| q.answer = Answerable::DenyOnly);
    refused(&|q| q.answer = Answerable::Computer);
    refused(&|q| q.kind = message::QuestionKind::Choice);
    refused(&|q| q.questions[0].options[0].role = Role::Choice);
    refused(&|q| q.questions[0].options[1].role = Role::AllowOnce);
}

fn session_of<'a>(
    json: &Value,
    deck_key: &'a mut Bytes<32>,
    instance: &'a mut Option<Instance>,
    session: &'a mut Bytes<32>,
    phone: &'a mut Bytes<16>,
) -> Session<'a> {
    *deck_key = Bytes(bytes(&json["deck_key"]));
    *session = Bytes(bytes(&json["session"]));
    *phone = Bytes(bytes(&json["phone"]));
    Session {
        version: 1,
        deck_key,
        instance: instance.insert(Instance::new(json["instance"].as_str().unwrap()).unwrap()),
        session,
        phone,
        generation: number(json["generation"].as_u64().unwrap()),
    }
}

/// Scenario: builds each signed string, the digest of one action of each kind, both kinds of pairing code, an agent's token and one notification, and compares them with examples in hex that another program made from the written format.
#[spec("phone/contract/009")]
#[test]
fn contract_009_byte_formats_match_the_stored_examples() {
    for kind in ["command", "files", "dialog", "other"] {
        let json = example(&format!("bytes/action_{kind}.json"));
        let action: Action = serde_json::from_value(json["action"].clone()).unwrap();
        assert_eq!(action.digest().0, bytes(&json["digest"]), "{kind}");
        assert_eq!(serde_json::to_value(&action).unwrap(), json["action"]);
    }

    let json = example("bytes/signed_pair.json");
    let pair = Pair {
        deck_key: &Bytes(bytes(&json["deck_key"])),
        session: &Bytes(bytes(&json["session"])),
        session_key: &Point::new(bytes(&json["session_key"])).unwrap(),
        approval_key: &Point::new(bytes(&json["approval_key"])).unwrap(),
    };
    assert_eq!(pair.message(), hex(json["message"].as_str().unwrap()));

    let (mut a, mut b, mut c, mut d) = (Bytes([0; 32]), None, Bytes([0; 32]), Bytes([0; 16]));
    let json = example("bytes/signed_send.json");
    let send = Send {
        session: session_of(&json, &mut a, &mut b, &mut c, &mut d),
        challenge: &Bytes(bytes(&json["challenge"])),
    };
    assert_eq!(send.message(), hex(json["message"].as_str().unwrap()));

    let json = example("bytes/signed_allow_once.json");
    let allow = AllowOnce {
        session: session_of(&json, &mut a, &mut b, &mut c, &mut d),
        agent: &AgentToken::new(json["agent"].as_str().unwrap()).unwrap(),
        question: &QuestionId::new(json["question"].as_str().unwrap()).unwrap(),
        question_revision: number(json["question_revision"].as_u64().unwrap()),
        action_digest: &Bytes(bytes(&json["action_digest"])),
        action_number: number(json["action_number"].as_u64().unwrap()),
        challenge: &Bytes(bytes(&json["challenge"])),
        expires_at: number(json["expires_at"].as_u64().unwrap()),
    };
    assert_eq!(allow.message(), hex(json["message"].as_str().unwrap()));

    let json = example("bytes/agent_token.json");
    let text = |name: &str| json[name].as_str().unwrap();
    let token = AgentToken::of(text("instance"), text("pane_id"), text("agent_id"));
    assert_eq!(token.as_str(), text("agent"));

    for kind in ["relay", "direct"] {
        let json = example(&format!("bytes/code_{kind}.json"));
        let read = PairingCode::from_text(json["text"].as_str().unwrap()).unwrap();
        assert_eq!(read.to_text().unwrap(), json["text"]);
        assert_eq!(read.deck_key.0, bytes(&json["deck_key"]));
        assert_eq!(read.endpoint.0, bytes(&json["endpoint"]));
        assert_eq!(read.secret.expose(), &bytes::<16>(&json["secret"]));
        let reach = match kind {
            "relay" => Reach::Relay(json["relay"].as_str().unwrap().into()),
            _ => Reach::Direct {
                port: u16::try_from(json["port"].as_u64().unwrap()).unwrap(),
                addresses: serde_json::from_value(json["addresses"].clone()).unwrap(),
            },
        };
        assert_eq!(read.reach, reach);
    }

    let (json, record, notice) = stored_notice();
    let sealed = envelope::seal_with(
        &record.key,
        &Bytes(bytes(&json["key_id"])),
        &notice,
        bytes(&json["nonce"]),
    );
    assert_eq!(sealed, bytes(&json["block"]));
}

fn refused<T: DeserializeOwned>(json: Value) {
    assert!(serde_json::from_value::<T>(json.clone()).is_err(), "{json}");
}

/// Scenario: takes every version 1 example and sets one value in it to null, each value in turn, except what a Brief says to its page. None of them can be read.
#[spec("phone/contract/010")]
#[test]
fn contract_010_null_is_refused_in_every_place() {
    let mut accepted = vec![];
    for (name, json) in &examples("request") {
        for json in with_a_null(json) {
            if Request::read(&serde_json::to_vec(&json).unwrap()).is_ok() {
                accepted.push(format!("request {name}: {json}"));
            }
        }
    }
    for (name, json) in &examples("answer") {
        // What a Brief says is for the page that draws it, and passes through
        // here unread.
        let unread = ["/ok/brief/messages", "/ok/brief/checked_refs"];
        for changed in with_a_null(json) {
            if unread
                .iter()
                .any(|at| changed.pointer(at) != json.pointer(at))
            {
                continue;
            }
            if reread_answer(name, &changed).is_some() {
                accepted.push(format!("answer {name}: {changed}"));
            }
        }
    }
    for directory in ["event", "refusal"] {
        for (name, json) in &examples(directory) {
            for json in with_a_null(json) {
                if FromDeck::read(&serde_json::to_vec(&json).unwrap()).is_ok() {
                    accepted.push(format!("{directory} {name}: {json}"));
                }
            }
        }
    }
    assert!(accepted.is_empty(), "{}", accepted.join("\n"));
}

/// Scenario: sends base64 with padding, with the other alphabet, with loose bits and of a wrong length, a key that is no uncompressed point, a number above 2^53, a fraction, a text that is too long, and fields that contradict each other. Each is refused while it is read.
#[spec("phone/contract/010")]
#[test]
fn contract_010_wrong_values_are_refused() {
    let good = "-_8AAAAAAAAAAAAAAAAAAA";
    assert!(serde_json::from_value::<Bytes<16>>(json!(good)).is_ok());
    refused::<Bytes<16>>(json!(format!("{good}==")));
    refused::<Bytes<16>>(json!("+/8AAAAAAAAAAAAAAAAAAA"));
    refused::<Bytes<16>>(json!("-_8AAAAAAAAAAAAAAAAAAB"));
    refused::<Bytes<16>>(json!("-_8AAAAAAAAAAAAAAAAAAAAA"));
    refused::<Bytes<16>>(json!("-_8A"));
    refused::<Bytes<16>>(json!(format!(" {good}")));
    refused::<Secret<16>>(json!("-_8A"));
    refused::<Signature>(json!(""));
    refused::<Signature>(json!("A".repeat(100)));

    assert!(Point::new([4; 65]).is_ok());
    for first in [0, 2, 3, 5] {
        let mut point = [4; 65];
        point[0] = first;
        assert!(Point::new(point).is_err());
        refused::<Point>(serde_json::to_value(Bytes(point)).unwrap());
    }
    refused::<Point>(serde_json::to_value(Bytes([4; 64])).unwrap());

    assert!(serde_json::from_value::<Number>(json!(Number::MAX)).is_ok());
    refused::<Number>(json!(Number::MAX + 1));
    refused::<Number>(json!(1.0));
    refused::<Number>(json!(-1));
    refused::<Number>(json!("1"));

    assert!(Chars::<1, 3>::new("\u{e9}\u{e9}\u{e9}").is_ok());
    refused::<Chars<1, 3>>(json!("abcd"));
    refused::<Chars<1, 3>>(json!(""));
    refused::<AgentToken>(json!("a b"));
    refused::<QuestionId>(json!("q/1"));

    let invalid = |name: &str, change: &dyn Fn(&mut Value)| {
        let mut json = example(&format!("request/{name}.json"));
        change(&mut json);
        let read = Request::read(&serde_json::to_vec(&json).unwrap());
        assert_eq!(
            read.unwrap_err(),
            BadRequest {
                id: Some(number(5)),
                code: Code::RequestInvalid
            },
            "{json}"
        );
    };
    invalid("pair", &|j| {
        j.as_object_mut().unwrap().remove("approval_signature");
    });
    invalid("pair", &|j| {
        j.as_object_mut().unwrap().remove("approval_key");
    });
    invalid("pair", &|j| j["approval_key"] = Value::Null);
    invalid("hello", &|j| j["versions"] = json!([]));
    invalid("answer", &|j| j["deny"] = json!(true));
    invalid("answer", &|j| j["answers"][1]["question"] = json!(0));
    invalid("answer", &|j| {
        j.as_object_mut().unwrap().remove("answers");
    });
    invalid("answer_deny", &|j| j["deny"] = json!(false));
    invalid("send_prompt", &|j| j["text"] = json!("x".repeat(4001)));

    for json in [
        &b"{"[..],
        b"[]",
        br#"{"op": "hello"}"#,
        br#"{"id": 0, "op": "list_agents"}"#,
    ] {
        assert_eq!(Request::read(json).unwrap_err().id, None);
    }
    for json in [
        &br#"{"id": 1}"#[..],
        br#"{"id": 1, "ok": {}, "error": {"code": "revoked"}}"#,
        br#"{"id": 1, "ok": {}, "event": "sending", "on": true}"#,
    ] {
        assert!(FromDeck::read(json).is_err());
    }

    assert_eq!(wire::length([0, 1, 0, 0], wire::MAX_FROM_PHONE), Ok(65536));
    assert_eq!(
        wire::length([0, 1, 0, 1], wire::MAX_FROM_PHONE),
        Err(Code::TooLarge)
    );
    assert_eq!(wire::encode(&"abc", 5).unwrap(), b"\0\0\0\x05\"abc\"");
    assert_eq!(wire::encode(&"abc", 4), Err(Code::TooLarge));
}

/// The example, the key record it opens with, and what it says.
fn stored_notice() -> (Value, KeyRecord, Notice) {
    let json = example("bytes/envelope.json");
    let record = KeyRecord {
        key: Secret::new(bytes(&json["key"])),
        generation: number(json["generation"].as_u64().unwrap()),
        phone: Bytes(bytes(&json["phone"])),
        deck_key: Bytes(bytes(&json["deck_key"])),
    };
    let notice = Notice {
        generation: record.generation,
        phone: record.phone,
        deck_key: record.deck_key,
        agent: AgentToken::new(json["agent"].as_str().unwrap()).unwrap(),
        message: Bytes(bytes(&json["message"])),
        expires: json["expires"].as_u64().unwrap(),
        deck_name: json["deck_name"].as_str().unwrap().into(),
        agent_name: json["agent_name"].as_str().unwrap().into(),
    };
    (json, record, notice)
}

const KEY_ID: Bytes<16> = Bytes([5; 16]);

/// Scenario: seals the same notification again and again, and once more in a new process that starts from the same key. No two blocks share a nonce or their encrypted bytes, so the sender keeps no count that a restart could repeat.
#[spec("phone/notify/012")]
#[test]
fn notify_012_equal_messages_never_make_equal_blocks() {
    const CHILD: &str = "PHONE_CONTRACT_TEST_SEAL_ONCE";
    let (_, record, notice) = stored_notice();
    let seal = || envelope::seal(&record.key, &KEY_ID, &notice).unwrap();
    if std::env::var_os(CHILD).is_some() {
        println!("nonce={:?}", &seal()[17..29]);
        return;
    }
    let started_anew = || {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("tests::notify_012_equal_messages_never_make_equal_blocks")
            .env(CHILD, "1")
            .output()
            .unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let start = output.find("nonce=").expect("the child sealed");
        output[start..].lines().next().unwrap().to_string()
    };
    assert_ne!(started_anew(), started_anew());

    let blocks: Vec<_> = (0..200).map(|_| seal()).collect();
    let distinct = |range: std::ops::Range<usize>| {
        let parts: std::collections::HashSet<_> =
            blocks.iter().map(|block| &block[range.clone()]).collect();
        parts.len()
    };
    assert_eq!(distinct(17..29), 200, "nonces");
    assert_eq!(distinct(29..1024), 200, "encrypted parts");
}

/// Scenario: changes each byte of a notification's header, a byte of its content and each byte of its tag, and makes blocks with a wrong field length, a byte in the padding, another pairing and an expiry that has passed. None opens, and each says why.
#[spec("phone/notify/013")]
#[test]
fn notify_013_a_changed_block_does_not_open() {
    let (json, record, notice) = stored_notice();
    let block: [u8; 1024] = bytes(&json["block"]);
    let now = notice.expires - 1;
    let open = |block: &[u8]| envelope::open(block, now, |_| Some(record.clone()));
    assert_eq!(open(&block).unwrap(), notice);

    for at in (0..29).chain([29, 500, 1007]).chain(1008..1024) {
        let mut changed = block;
        changed[at] ^= 1;
        let expected = match at {
            0 => OpenError::Form,
            _ => OpenError::Forged,
        };
        assert_eq!(open(&changed).unwrap_err(), expected, "byte {at}");
    }
    assert_eq!(open(&block[..1023]).unwrap_err(), OpenError::Form);
    assert_eq!(
        open(&[&block[..], &[0]].concat()).unwrap_err(),
        OpenError::Form
    );
    assert_eq!(
        envelope::open(&block, now, |id| {
            assert_eq!(id.0, bytes(&json["key_id"]));
            None
        })
        .unwrap_err(),
        OpenError::UnknownKey
    );

    // Blocks that the right key made, with content that is not as agreed.
    let fields: [Vec<u8>; 8] = [
        notice.generation.get().to_be_bytes().to_vec(),
        notice.phone.0.to_vec(),
        notice.deck_key.0.to_vec(),
        notice.agent.as_str().into(),
        notice.message.0.to_vec(),
        notice.expires.to_be_bytes().to_vec(),
        notice.deck_name.clone().into(),
        notice.agent_name.clone().into(),
    ];
    let plain = |fields: &[Vec<u8>]| {
        let mut plain = Vec::new();
        for field in fields {
            crate::put(&mut plain, field);
        }
        plain
    };
    let sealed = |plain| open(&envelope::seal_plain(&record.key, &KEY_ID, plain, [1; 12]));
    assert_eq!(sealed(plain(&fields)).unwrap(), notice);
    for at in 0..8 {
        // A length that says more than is there, and a field that is too long.
        let mut changed = plain(&fields);
        let start = plain(&fields[..at]).len();
        changed[start] = 1;
        assert_eq!(
            sealed(changed).unwrap_err(),
            OpenError::Fields,
            "field {at}"
        );
        let mut longer = fields.clone();
        longer[at].extend([b'x'; 321]);
        assert_eq!(
            sealed(plain(&longer)).unwrap_err(),
            OpenError::Fields,
            "field {at}"
        );
    }
    let mut padded = plain(&fields);
    padded.resize(979, 0);
    *padded.last_mut().unwrap() = 1;
    assert_eq!(sealed(padded).unwrap_err(), OpenError::Fields);

    let mut others = [record.clone(), record.clone(), record.clone()];
    others[0].generation = number(4);
    others[1].phone = Bytes([0; 16]);
    others[2].deck_key = Bytes([0; 32]);
    for other in others {
        let opened = envelope::open(&block, now, |_| Some(other));
        assert_eq!(opened.unwrap_err(), OpenError::OtherPairing);
    }
    let late = envelope::open(&block, notice.expires, |_| Some(record.clone()));
    assert_eq!(late.unwrap_err(), OpenError::Expired);
}

/// Scenario: opens the stored notification with its key, then seals one with the longest names and every field at its limit. It still fits, and a name that is too long is cut between two characters.
#[spec("phone/notify/016")]
#[test]
fn notify_016_the_stored_example_opens_and_the_longest_names_fit() {
    let (json, record, mut notice) = stored_notice();
    let open = |block: &[u8]| envelope::open(block, 0, |_| Some(record.clone())).unwrap();
    assert_eq!(open(&bytes::<1024>(&json["block"])), notice);

    notice.agent = AgentToken::new("a".repeat(64)).unwrap();
    notice.expires = u64::MAX;
    notice.deck_name = "\u{1f980}".repeat(50);
    notice.agent_name = "\u{1f980}".repeat(80);
    assert_eq!(notice.deck_name.len(), envelope::MAX_DECK_NAME_BYTES);
    assert_eq!(notice.agent_name.len(), envelope::MAX_AGENT_NAME_BYTES);
    let block = envelope::seal(&record.key, &KEY_ID, &notice).unwrap();
    assert_eq!(open(&block), notice);

    notice.deck_name = format!("x{}", "\u{1f980}".repeat(50));
    let block = envelope::seal(&record.key, &KEY_ID, &notice).unwrap();
    assert_eq!(
        open(&block).deck_name,
        format!("x{}", "\u{1f980}".repeat(49))
    );
}

/// Scenario: prints a pairing code and a secret the way a log would. The secret's bytes do not appear.
#[spec("phone/contract/010")]
#[test]
fn contract_010_a_secret_does_not_show_in_a_log() {
    let code = code(Reach::Relay("https://r.example/".into()));
    let shown = format!("{code:?}");
    assert!(shown.contains("(secret)") && !shown.contains("200"));
}

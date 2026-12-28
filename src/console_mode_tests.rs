//! What the daemon makes of a helper that fails ([`super`], PRD #2828): no
//! answer, or one it cannot trust, is no reading, and without a reading
//! nothing is typed.
//!
//! The helper is a thread at the other end of two pipes ([`FakeHelper`]),
//! which the real reader speaks to as it does to the real one. The first tests
//! ask the reader itself, on every system; on Windows the last ones ring the
//! doorbell of a real ConPTY pane through it.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{ANSWER_WAIT, Answer, FORMAT, Link, Pane, Reader, Request, Target};

/// How a helper behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// Answers that the program reads single keys.
    Raw,
    /// Answers that the console edits lines.
    EditsLines,
    /// Answers that it reads single keys and gets a paste as keys too.
    PastesAsKeys,
    /// Answers as a helper that does not say how a paste arrives.
    SayNothingOfPastes,
    NotStart,
    EndAtOnce,
    StaySilent,
    AnswerGarbage,
    SpeakAnotherFormat,
    AnswerForAnotherNonce,
    AnswerForAnotherGeneration,
    AnswerForAnotherPid,
    AnswerForAnotherStart,
    SayItCannot,
}

/// Every way to fail, each ending in no reading.
const FAILURES: [Does; 10] = [
    Does::NotStart,
    Does::EndAtOnce,
    Does::StaySilent,
    Does::AnswerGarbage,
    Does::SpeakAnotherFormat,
    Does::AnswerForAnotherNonce,
    Does::AnswerForAnotherGeneration,
    Does::AnswerForAnotherPid,
    Does::AnswerForAnotherStart,
    Does::SayItCannot,
];

/// The helper the reader starts, whose behaviour a test changes as it runs:
/// each question is answered as it says at that moment.
#[derive(Clone)]
struct FakeHelper {
    does: Arc<Mutex<Does>>,
    /// A pane's keys: once they hold the deck's whole line, the helper stays
    /// silent.
    silent_after: Option<PathBuf>,
}

impl FakeHelper {
    fn that(does: Does) -> Self {
        Self {
            does: Arc::new(Mutex::new(does)),
            silent_after: None,
        }
    }

    fn now(&self, does: Does) {
        *self.does.lock().unwrap() = does;
    }

    fn does(&self) -> Does {
        let notified = self.silent_after.as_ref().is_some_and(|keys| {
            std::fs::read_to_string(keys).is_ok_and(|keys| keys.contains(" inbox fetch"))
        });
        if notified {
            Does::StaySilent
        } else {
            *self.does.lock().unwrap()
        }
    }

    fn reader(&self) -> Reader {
        let helper = self.clone();
        Reader::with_links(move || helper.start())
    }

    fn start(&self) -> io::Result<Link> {
        if self.does() == Does::NotStart {
            return Err(io::Error::other("no helper"));
        }
        let (questions, requests) = io::pipe()?;
        let (answers, mut out) = io::pipe()?;
        let helper = self.clone();
        std::thread::spawn(move || {
            let format = match helper.does() {
                Does::EndAtOnce => return,
                Does::SpeakAnotherFormat => FORMAT + 1,
                _ => FORMAT,
            };
            if writeln!(out, r#"{{"format":{format}}}"#).is_err() {
                return;
            }
            for question in BufReader::new(questions).lines() {
                let Ok(question) = question else { return };
                let asked: Request = serde_json::from_str(&question).expect("a question");
                let mut answer = Answer {
                    nonce: asked.nonce,
                    generation: asked.generation,
                    pid: asked.pid,
                    start: asked.start,
                    line: Some(false),
                    echo: Some(false),
                    vt: Some(true),
                    error: None,
                };
                let mut line = String::new();
                match helper.does() {
                    Does::Raw => {}
                    Does::EditsLines => {
                        answer.line = Some(true);
                        answer.echo = Some(true);
                    }
                    Does::PastesAsKeys => answer.vt = Some(false),
                    Does::SayNothingOfPastes => answer.vt = None,
                    Does::StaySilent => continue,
                    Does::AnswerGarbage => line = "raw, probably".into(),
                    Does::AnswerForAnotherNonce => answer.nonce += 1,
                    Does::AnswerForAnotherGeneration => answer.generation.push('x'),
                    Does::AnswerForAnotherPid => answer.pid += 1,
                    Does::AnswerForAnotherStart => answer.start += 1,
                    Does::SayItCannot => {
                        answer.line = None;
                        answer.echo = None;
                        answer.vt = None;
                        answer.error = Some("no console".into());
                    }
                    Does::NotStart | Does::EndAtOnce | Does::SpeakAnotherFormat => return,
                }
                if line.is_empty() {
                    line = serde_json::to_string(&answer).expect("an answer");
                }
                if writeln!(out, "{line}").is_err() {
                    return;
                }
            }
        });
        Ok(Link {
            requests: Box::new(requests),
            answers: Box::new(BufReader::new(answers)),
            end: Box::new(|| {}),
        })
    }
}

/// A pane whose console is this process's own, as far as the reader can tell.
fn pane(helper: &FakeHelper) -> Pane {
    let pid = std::process::id();
    let start = crate::platform::proc::process_start_of(pid).expect("this process's start");
    Pane::new(
        helper.reader(),
        "generation-1".into(),
        Target::Pane { pid, start },
    )
}

/// What one step gets, asked for again and again as the doorbell does.
fn step(pane: &Pane) -> Result<(), &'static str> {
    step_from(pane, &mut None)
}

/// The same for a step whose start is in `step`.
fn step_from(pane: &Pane, step: &mut Option<Instant>) -> Result<(), &'static str> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(evidence) = pane.for_step(step, false) {
            return evidence;
        }
        assert!(Instant::now() < deadline, "the step was never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_step_gets_what_the_console_is_set_to() {
    let helper = FakeHelper::that(Does::Raw);
    let pane = pane(&helper);
    assert_eq!(step(&pane), Ok(()));
    helper.now(Does::EditsLines);
    // A good reading is there already, from before this step: the step does
    // not take it.
    assert_eq!(pane.newest(Duration::from_secs(60), false), Some(Ok(())));
    assert_eq!(step(&pane), Err("input_mode_cooked"));
    helper.now(Does::Raw);
    assert_eq!(step(&pane), Ok(()));
}

/// Codex shows that it takes pastes on every console, so the console itself has
/// to say that one arrives as a paste. What does not say so counts as no.
#[test]
fn an_agent_that_needs_pastes_is_refused_where_one_arrives_as_keys() {
    let every = Duration::from_secs(60);
    for (does, codex) in [
        (Does::Raw, Ok(())),
        (Does::PastesAsKeys, Err("paste_as_keys")),
        (Does::SayNothingOfPastes, Err("paste_as_keys")),
        (Does::EditsLines, Err("input_mode_cooked")),
    ] {
        let pane = pane(&FakeHelper::that(does));
        let other = match does {
            Does::EditsLines => codex,
            _ => Ok(()),
        };
        assert_eq!(step(&pane), other, "{does:?}");
        assert_eq!(pane.newest(every, true), Some(codex), "{does:?}");
        let mut asked = None;
        let read = Instant::now() + Duration::from_secs(10);
        let codexs = loop {
            if let Some(evidence) = pane.for_step(&mut asked, true) {
                break evidence;
            }
            assert!(Instant::now() < read, "{does:?}: never read");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(codexs, codex, "{does:?}");
    }
}

/// Two callers can wait for one pane at once, such as a ring and a button that
/// types. The one that came later does not take a reading from before it.
#[test]
fn a_step_is_not_served_by_a_reading_another_step_waited_for() {
    let helper = FakeHelper::that(Does::Raw);
    let pane = pane(&helper);
    let (mut first, mut second) = (None, None);
    assert_eq!(pane.for_step(&mut first, false), None);
    let read = Instant::now() + Duration::from_secs(10);
    while pane.newest(Duration::from_secs(60), false).is_none() {
        assert!(Instant::now() < read, "never read");
        std::thread::sleep(Duration::from_millis(1));
    }
    helper.now(Does::EditsLines);
    assert_eq!(pane.for_step(&mut second, false), None);
    assert_eq!(pane.for_step(&mut first, false), Some(Ok(())));
    assert_eq!(step_from(&pane, &mut second), Err("input_mode_cooked"));
}

/// A step that was given up leaves its start behind. Whoever goes on from it
/// later gets a reading of its own, not one from that time.
#[test]
fn a_reading_for_a_step_that_was_given_up_does_not_serve_a_later_one() {
    let helper = FakeHelper::that(Does::Raw);
    let pane = pane(&helper);
    let mut given_up = None;
    assert_eq!(pane.for_step(&mut given_up, false), None);
    // On a busy machine the reading starts late, and its age counts from then.
    // Looked at without asking for another one.
    let read = Instant::now() + Duration::from_secs(10);
    while pane.state.lock().newest.is_none() {
        assert!(Instant::now() < read, "never read");
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(ANSWER_WAIT + Duration::from_millis(100));
    helper.now(Does::EditsLines);
    assert_eq!(
        pane.newest(Duration::from_secs(60), false),
        Some(Ok(())),
        "read while the step waited"
    );
    assert_eq!(step_from(&pane, &mut given_up), Err("input_mode_cooked"));
}

#[test]
fn a_helper_that_fails_gives_a_step_no_reading_and_a_better_one_after_it_does() {
    for fails in FAILURES {
        let helper = FakeHelper::that(fails);
        let pane = pane(&helper);
        assert_eq!(step(&pane), Err("input_mode_unverified"), "{fails:?}");
        // The step ends when its time is up, which can be just before the
        // reading that failed is in.
        let failed = Instant::now() + Duration::from_secs(10);
        let newest = loop {
            if let Some(newest) = pane.newest(Duration::from_secs(60), false) {
                break newest;
            }
            assert!(Instant::now() < failed, "{fails:?}: no reading");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(newest, Err("input_mode_unverified"), "{fails:?}");
        helper.now(Does::Raw);
        // The reader waits between its tries, at most two seconds.
        let repaired = Instant::now() + Duration::from_secs(10);
        while step(&pane).is_err() {
            assert!(Instant::now() < repaired, "{fails:?}: never read again");
        }
    }
}

/// The thread that asks could not be started, so every question finds the
/// queue closed. Asking then returns, and the pane says it has no reading.
#[test]
fn a_pane_whose_reader_has_no_thread_gets_no_reading_and_does_not_hang() {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let pane = pane(&FakeHelper::that(Does::Raw));
        let (queue, _) = std::sync::mpsc::channel();
        assert!(pane.reader.shared.queue.set(Mutex::new(queue)).is_ok());
        let first = pane.newest(Duration::from_secs(60), false);
        let _ = done.send((first, step(&pane), step(&pane)));
    });
    let none = Err("input_mode_unverified");
    assert_eq!(
        finished.recv_timeout(Duration::from_secs(20)),
        Ok((Some(none), none, none))
    );
}

#[test]
fn a_helper_that_fails_after_a_good_reading_leaves_the_next_step_without_one() {
    for fails in FAILURES {
        let helper = FakeHelper::that(Does::Raw);
        let pane = pane(&helper);
        assert_eq!(step(&pane), Ok(()), "{fails:?}");
        helper.now(fails);
        assert_eq!(step(&pane), Err("input_mode_unverified"), "{fails:?}");
    }
}

#[cfg(windows)]
#[path = "../tests/support/pane_stand_in.rs"]
mod pane_stand_in;

#[cfg(windows)]
mod ringing {
    use super::pane_stand_in::{self, COLS, Plays, ROWS};
    use super::*;
    use crate::agent_pty::{AgentPtyRegistry, RingOutcome, SpawnOptions};
    use crate::event::AgentType;

    const PANE: &str = "console-mode-pane";
    const WAIT: Duration = Duration::from_secs(30);

    /// Not a test of its own: the agent in this file's panes.
    #[test]
    fn stand_in_agent() {
        pane_stand_in::be_an_agent();
    }

    /// A registry that reads its panes' input mode through `helper`, and one
    /// pane with a stand-in for Claude Code in it.
    struct Ringing {
        registry: Arc<AgentPtyRegistry>,
        agent: String,
        dir: tempfile::TempDir,
    }

    impl Ringing {
        async fn start(helper: &FakeHelper) -> Self {
            Self::start_in(tempfile::tempdir().expect("tempdir"), helper).await
        }

        async fn start_in(dir: tempfile::TempDir, helper: &FakeHelper) -> Self {
            let registry = Arc::new(AgentPtyRegistry::new());
            registry.set_mode_reader_for_test(helper.reader());
            let module = module_path!().split_once("::").expect("a path").1;
            let command = format!(
                "\"{}\" --exact {module}::stand_in_agent --nocapture",
                std::env::current_exe().expect("this test").display()
            );
            let folder = dir.path().to_str().expect("UTF-8").to_string();
            let agent = registry
                .spawn_agent(SpawnOptions {
                    command: Some(&command),
                    cwd: Some(&folder),
                    rows: ROWS,
                    cols: COLS,
                    agent_type: Some(AgentType::ClaudeCode),
                    env: crate::test_isolation::pin_unreachable_endpoints(vec![
                        ("DOT_AGENT_DECK_PANE_ID".to_string(), PANE.to_string()),
                        (pane_stand_in::DIR.into(), folder.clone()),
                        (pane_stand_in::AGENT.into(), Plays::Claude.name().into()),
                    ]),
                    ..SpawnOptions::default()
                })
                .expect("start the stand-in");
            let ringing = Self {
                registry,
                agent,
                dir,
            };
            ringing
                .until("the stand-in is ready", || ringing.file("ready").is_some())
                .await;
            ringing
        }

        fn file(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.dir.path().join(name)).ok()
        }

        fn keys(&self) -> String {
            self.file("keys").unwrap_or_default()
        }

        async fn until(&self, what: &str, mut holds: impl FnMut() -> bool) {
            let deadline = Instant::now() + WAIT;
            while !holds() {
                assert!(Instant::now() < deadline, "{what}: it never was");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        async fn ring(&self) -> crate::agent_pty::RingReport {
            self.registry
                .ring_doorbell(
                    PANE,
                    &self.agent,
                    crate::inbox::MessageId::parse("m-abcdefgh-0123456789abcdef").unwrap(),
                    true,
                    || async { true },
                )
                .await
        }

        /// Ring until the notice is in the keys, or fail with the last report.
        async fn ring_until_typed(&self, why: &str) -> crate::agent_pty::RingReport {
            let deadline = Instant::now() + WAIT;
            loop {
                let report = self.ring().await;
                if self.keys().contains(" inbox fetch") {
                    return report;
                }
                assert!(
                    Instant::now() < deadline,
                    "{why}: nothing was typed: {report:?}"
                );
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }

    impl Drop for Ringing {
        fn drop(&mut self) {
            let _ = self.registry.close_agent(&self.agent);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nothing_is_typed_while_the_helper_fails_and_once_after_it_is_repaired() {
        for fails in FAILURES {
            let helper = FakeHelper::that(fails);
            let ringing = Ringing::start(&helper).await;
            ringing
                .until("the deck says why it does not type", || {
                    ringing
                        .registry
                        .doorbell_refusal(PANE, &ringing.agent, true)
                        == Some("input_mode_unverified")
                })
                .await;
            let report = ringing.ring().await;
            assert!(
                format!("{report:?}").contains("input_mode_unverified"),
                "{fails:?}: {report:?}"
            );
            assert_eq!(ringing.keys(), "", "{fails:?}");

            // The same pane takes the notice then, so the helper was the one
            // thing in the way.
            helper.now(Does::Raw);
            ringing
                .ring_until_typed(&format!("{fails:?}, repaired"))
                .await;
            ringing
                .until("the line was entered", || ringing.keys().contains('\r'))
                .await;
            let keys = ringing.keys();
            assert_eq!(
                keys.matches(" inbox fetch").count(),
                1,
                "{fails:?}: {keys:?}"
            );
            assert_eq!(keys.matches('\r').count(), 1, "{fails:?}: {keys:?}");
        }
    }

    /// PR #2945: a program that was killed leaves its empty box on the screen,
    /// and here the console still reads single keys as far as the helper says.
    /// The pane went with its program, so nothing is typed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nothing_is_typed_into_the_box_of_a_program_that_ended() {
        let helper = FakeHelper::that(Does::Raw);
        let ringing = Ringing::start(&helper).await;
        // The box takes the notice while the program runs.
        ringing.ring_until_typed("while it runs").await;
        ringing
            .until("the line was entered", || ringing.keys().contains('\r'))
            .await;

        std::fs::write(ringing.dir.path().join("end"), "").expect("end the program");
        // Not before it is gone: until then the box is a live one's, and a
        // ring may type into it.
        ringing
            .until("the pane ended with its program", || {
                !ringing.registry.agent_is_live(&ringing.agent)
            })
            .await;
        let before = ringing.keys();
        let report = ringing.ring().await;
        assert_eq!(report.outcome, RingOutcome::NotOwner, "{report:?}");
        assert_eq!(ringing.keys(), before);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_enter_follows_the_line_when_the_helper_stops_answering() {
        // It goes quiet once the whole line has reached the agent, which draws
        // the line only then: the deck asks again after it shows.
        let dir = tempfile::tempdir().expect("tempdir");
        let helper = FakeHelper {
            silent_after: Some(dir.path().join("keys")),
            ..FakeHelper::that(Does::Raw)
        };
        let ringing = Ringing::start_in(dir, &helper).await;
        let report = ringing.ring_until_typed("a good helper").await;
        // An Enter on its way gets the time to arrive.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let keys = ringing.keys();
        assert!(!report.cr_reached, "{report:?}: {keys:?}");
        assert_eq!(keys.matches(" inbox fetch").count(), 1, "{keys:?}");
        assert_eq!(keys.matches('\r').count(), 0, "{report:?}: {keys:?}");
    }
}

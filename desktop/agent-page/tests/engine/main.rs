//! Checks the page view on this system's real web engine.
//!
//! Every scenario in `scenarios.rs` looks for one way out of a page. It runs
//! twice: under its own name with the view as the app opens it, where it must
//! find nothing, and as `<name>::opened` with one protection off, where it must
//! find the way out. A check that finds nothing either way would prove nothing.
//!
//! These need a window system, put windows on it and let pages spin, so they run
//! only when `DAD_PAGE_ENGINE_TESTS=1` asks for them. Without it they are listed
//! as ignored, so `cargo test-fast` reports them skipped. With it, a scenario
//! that cannot run fails. On Linux without a display, wrap the command in
//! `xvfb-run -a`:
//!
//! ```text
//! DAD_PAGE_ENGINE_TESTS=1 cargo nextest run -p agent-page --test engine
//! ```
//!
//! Its own `main`, because a webview needs the process's main thread. It speaks
//! the part of the standard harness's command line that nextest uses, and gives
//! each scenario a process of its own.

mod listener;
mod scenarios;
mod stage;

use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use scenarios::{Breach, SCENARIOS, Scenario};

const ASKED: &str = "DAD_PAGE_ENGINE_TESTS";

/// Well past the slowest, which waits out a page that is never ended.
const LIMIT: Duration = Duration::from_secs(120);

/// A scenario as one test: with everything on, or with its protection off.
#[derive(Clone, Copy)]
struct Test {
    scenario: &'static Scenario,
    opened: bool,
}

impl Test {
    fn name(&self) -> String {
        let suffix = if self.opened { "::opened" } else { "" };
        format!("{}{suffix}", self.scenario.name)
    }

    fn run(&self) -> Result<(), String> {
        let off = if self.opened {
            self.scenario.opened
        } else {
            &[]
        };
        match ((self.scenario.check)(off), self.opened) {
            (Ok(()), false) => Ok(()),
            (Err(Breach(what)), false) => Err(format!("a page got out: {what}")),
            (Err(Breach(what)), true) => {
                println!("with {off:?} off, as it should be: {what}");
                Ok(())
            }
            (Ok(()), true) => Err(format!(
                "with {off:?} off this check still found nothing, so it proves nothing"
            )),
        }
    }
}

fn tests() -> Vec<Test> {
    let mut tests = Vec::new();
    for scenario in SCENARIOS {
        tests.push(Test {
            scenario,
            opened: false,
        });
        if !scenario.opened.is_empty() {
            tests.push(Test {
                scenario,
                opened: true,
            });
        }
    }
    tests
}

/// Runs one test in a process of its own, and ends that when it takes too long.
fn run_apart(test: &Test) -> &'static str {
    let mut child = Command::new(std::env::current_exe().expect("this program"))
        .args([&test.name(), "--exact", "--include-ignored"])
        .spawn()
        .expect("this program runs");
    let until = Instant::now() + LIMIT;
    loop {
        match child.try_wait().expect("its status") {
            Some(status) if status.success() => return "ok",
            Some(_) => return "FAILED",
            None if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return "TIMED OUT";
            }
        }
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| arguments.iter().any(|argument| argument == flag);
    let asked = std::env::var(ASKED).is_ok_and(|value| value == "1");
    if has("--list") {
        if !asked || !has("--ignored") {
            for test in tests() {
                println!("{}: test", test.name());
            }
        }
        return ExitCode::SUCCESS;
    }
    let filter = arguments.iter().find(|argument| !argument.starts_with('-'));
    let chosen: Vec<Test> = tests()
        .into_iter()
        .filter(|test| match filter {
            Some(filter) if has("--exact") => test.name() == *filter,
            Some(filter) => test.name().contains(filter.as_str()),
            None => true,
        })
        .collect();
    if !asked && !has("--ignored") && !has("--include-ignored") {
        println!(
            "{} ignored: set {ASKED}=1 to run them on the real engine",
            chosen.len()
        );
        return ExitCode::SUCCESS;
    }
    if let ([test], true) = (chosen.as_slice(), has("--exact")) {
        return match test.run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("{}: {why}", test.name());
                ExitCode::FAILURE
            }
        };
    }
    let mut failed = 0;
    for test in &chosen {
        let started = Instant::now();
        let verdict = run_apart(test);
        let took = started.elapsed().as_secs_f32();
        println!("test {} ... {verdict} ({took:.1}s)", test.name());
        failed += usize::from(verdict != "ok");
    }
    println!("{} run, {failed} failed", chosen.len());
    ExitCode::from(u8::from(failed > 0))
}

//! Checks the page view on this system's real web engine.
//!
//! Most scenarios in `scenarios.rs` look for a way out of a page, and the others
//! check what the app does with one. Each runs under its own name with the view as
//! the app opens it, where it must find nothing wrong. One that lists protections
//! runs again as `<name>::opened` with those off, where it must see every route it
//! names. One it does not see there proves nothing.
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
#[allow(dead_code, unused_imports)] // The versions, and its own tests, are for others.
#[path = "../../../../src/page_libraries.rs"]
mod page_libraries;
mod scenarios;
mod stage;

use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use scenarios::{NO_CONTROL, Run, SCENARIOS, Scenario};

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
        let Scenario { opened, ways, .. } = self.scenario;
        let (off, ways) = if self.opened {
            (*opened, *ways)
        } else {
            Default::default()
        };
        let seen = (self.scenario.check)(&Run { off, ways });
        if !self.opened {
            return if seen.is_empty() {
                Ok(())
            } else {
                Err(format!("a page got out: {}", seen.join(", ")))
            };
        }
        println!("with {off:?} off: {}", seen.join(", "));
        let missed = |way: &&&str| !seen.iter().any(|seen| seen == *way);
        let missed: Vec<&str> = ways.iter().filter(missed).copied().collect();
        if missed.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "with {off:?} off this check still did not see {}, so it proves nothing about that",
                missed.join(", ")
            ))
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
    // GTK asks a session's services for things no test needs, and waits 25 seconds
    // for each run where there is no session, as in CI.
    #[cfg(target_os = "linux")]
    // SAFETY: nothing else runs in this process yet.
    unsafe {
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "disabled:");
    }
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
    // TEMPORARY, issue #3131: only the pages that grow in a loop, eight times each.
    let chosen: Vec<Test> = chosen
        .iter()
        .filter(|test| test.name().starts_with("a_page_that_grows") && !test.opened)
        .flat_map(|test| [*test; 20])
        .collect();
    let mut failed = 0;
    for test in &chosen {
        let started = Instant::now();
        let verdict = run_apart(test);
        let took = started.elapsed().as_secs_f32();
        println!("test {} ... {verdict} ({took:.1}s)", test.name());
        failed += usize::from(verdict != "ok");
    }
    if filter.is_none() {
        for (what, why) in NO_CONTROL {
            println!("not proven, {what}: {why}");
        }
    }
    println!("{} run, {failed} failed", chosen.len());
    ExitCode::from(u8::from(failed > 0))
}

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
//! that cannot run fails:
//!
//! ```text
//! DAD_PAGE_ENGINE_TESTS=1 cargo test -p agent-page --test engine
//! ```
//!
//! On Linux that runs a few at once, each lane on an X server of its own
//! (`lane.rs`), so it needs `Xvfb` and no display.
//!
//! Its own `main`, because a webview needs the process's main thread. It speaks
//! the part of the standard harness's command line that nextest uses, and gives
//! each scenario a process of its own.

mod lane;
mod listener;
#[allow(dead_code, unused_imports)] // The versions, and its own tests, are for others.
#[path = "../../../../src/page_libraries.rs"]
mod page_libraries;
mod scenarios;
mod stage;

use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use lane::{Lane, Ran};
use scenarios::{NO_CONTROL, Run, SCENARIOS, Scenario};

const ASKED: &str = "DAD_PAGE_ENGINE_TESTS";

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

/// Runs each test in a process of its own, a few at once where they can be kept
/// apart. How many failed, and how many were not run.
///
/// The first lane alone takes the greedy ones, so that no two of them share the
/// machine, and then helps with the others. A lone lane takes all in their order.
/// A lane where something could not be stopped takes no more, so a test can be left
/// that no lane took.
fn run_apart(tests: &[Test]) -> (usize, usize) {
    let count = lane::count().min(tests.len());
    let (first, others): (Vec<&Test>, Vec<&Test>) = tests
        .iter()
        .partition(|test| count == 1 || test.scenario.greedy);
    let (first, others) = (
        &Mutex::new(first.into_iter()),
        &Mutex::new(others.into_iter()),
    );
    let failed = &AtomicUsize::new(0);
    let lanes: Vec<Lane> = (0..count).map(|_| Lane::new()).collect();
    std::thread::scope(|scope| {
        for (number, lane) in lanes.iter().enumerate() {
            scope.spawn(move || {
                let next = || {
                    let greedy = (number == 0).then(|| first.lock().unwrap().next());
                    greedy.flatten().or_else(|| others.lock().unwrap().next())
                };
                while let Some(test) = next() {
                    let started = Instant::now();
                    let Ran {
                        verdict,
                        printed,
                        stuck,
                    } = lane.run(&test.name());
                    let took = started.elapsed().as_secs_f32();
                    // At once, so that no other lane's lines come between.
                    println!("{printed}test {} ... {verdict} ({took:.1}s)", test.name());
                    failed.fetch_add(usize::from(verdict != "ok"), Relaxed);
                    if stuck {
                        break;
                    }
                }
            });
        }
    });
    let left = [first, others].map(|tests| tests.lock().unwrap().by_ref().collect::<Vec<_>>());
    for test in left.iter().flatten() {
        println!("test {} ... NOT RUN", test.name());
    }
    (failed.load(Relaxed), left.iter().map(Vec::len).sum())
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
    let (failed, left) = run_apart(&chosen);
    if filter.is_none() {
        for (what, why) in NO_CONTROL {
            println!("not proven, {what}: {why}");
        }
    }
    println!("{} run, {failed} failed", chosen.len() - left);
    if left > 0 {
        println!("{left} not run");
    }
    ExitCode::from(u8::from(failed + left > 0))
}

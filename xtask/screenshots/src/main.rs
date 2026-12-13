//! `cargo docs-screenshots` — regenerate the docs screenshots of both clients
//! from named scenarios (issue #1322).
//!
//! ```text
//! cargo docs-screenshots --list
//! cargo docs-screenshots                                  # every scenario, both clients
//! cargo docs-screenshots --scenario dashboard             # one scenario, both clients
//! cargo docs-screenshots --client desktop                 # every desktop image
//! cargo docs-screenshots --out <dir>                      # somewhere other than docs/img
//! cargo docs-screenshots --theme light                    # one theme of the pair
//! cargo docs-screenshots --single-theme dark              # the landing/installation names
//! ```
//!
//! Every image comes in a light and a dark version by default (PR #2491),
//! `<scenario>-<client>-light.png` and `<scenario>-<client>-dark.png`.
//! `--single-theme` writes one theme under the theme-less
//! `<scenario>-<client>.png` the landing page and `docs/installation.md`
//! reference.
//!
//! Two stages. The TUI stage runs the `#[ignore]`d captures in
//! `tests/e2e_docs_screenshots.rs` under `--features e2e`: each drives the
//! real binary in the L2 PTY harness against an isolated sandbox and writes
//! `<scenario>-tui.html`. The browser stage runs
//! `desktop/playwright.screenshots.config.ts` in Chromium: it screenshots the
//! desktop scenarios off the production web build and rasterizes the TUI HTML,
//! writing every PNG into `--out`. `docs/develop/docs-screenshots.md` has the
//! rest.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use xtask_screenshots::scenarios::{self, Client, Naming, SCENARIOS, Scenario, Theme};
use xtask_screenshots::{
    NAMING_ENV, OUT_DIR_ENV, PORT_ENV, RUN_DIR_ENV, THEMES_ENV, TUI_HTML_DIR_ENV, WEB_BUILD_ENV,
};

const USAGE: &str = "\
usage: cargo docs-screenshots [--list] [--scenario <name>]... [--client tui|desktop]...
                              [--theme light|dark]... | [--single-theme light|dark] [--out <dir>]

  --list                 print the scenarios and exit
  --scenario <name>      only this scenario (repeatable; default: all)
  --client <client>      only this client, tui or desktop (repeatable; default: both)
  --theme <theme>        only this theme, light or dark (repeatable; default: both),
                         each image named <scenario>-<client>-<theme>.png
  --single-theme <theme> one theme, each image named <scenario>-<client>.png: the
                         names the landing page and docs/installation.md use
  --out <dir>            write the PNGs here instead of docs/img";

#[derive(Debug, PartialEq, Eq)]
struct Args {
    list: bool,
    scenarios: Vec<String>,
    clients: BTreeSet<Client>,
    themes: BTreeSet<Theme>,
    naming: Naming,
    out: Option<PathBuf>,
}

fn parse_args(raw: &[String]) -> Result<Args, String> {
    let mut args = Args {
        list: false,
        scenarios: Vec::new(),
        clients: BTreeSet::new(),
        themes: BTreeSet::new(),
        naming: Naming::Paired,
        out: None,
    };
    let mut single: Option<Theme> = None;
    let mut it = raw.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            // `cargo docs-screenshots -- --list` passes a second `--`.
            "--" => {}
            "--list" => args.list = true,
            "--scenario" => {
                let name = it.next().ok_or("--scenario needs a name")?;
                if scenarios::find(name).is_none() {
                    return Err(format!("unknown scenario {name:?}; --list shows them"));
                }
                args.scenarios.push(name.clone());
            }
            "--client" => {
                let text = it.next().ok_or("--client needs tui or desktop")?;
                let client = Client::parse(text)
                    .ok_or_else(|| format!("unknown client {text:?}; use tui or desktop"))?;
                args.clients.insert(client);
            }
            "--theme" => {
                let text = it.next().ok_or("--theme needs light or dark")?;
                let theme = Theme::parse(text)
                    .ok_or_else(|| format!("unknown theme {text:?}; use light or dark"))?;
                args.themes.insert(theme);
            }
            "--single-theme" => {
                let text = it.next().ok_or("--single-theme needs light or dark")?;
                let theme = Theme::parse(text)
                    .ok_or_else(|| format!("unknown theme {text:?}; use light or dark"))?;
                if single.replace(theme).is_some() {
                    return Err("--single-theme is given once".into());
                }
            }
            "--out" => {
                let dir = it.next().ok_or("--out needs a directory")?;
                args.out = Some(PathBuf::from(dir));
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    if args.clients.is_empty() {
        args.clients.extend(Client::ALL);
    }
    match single {
        Some(_) if !args.themes.is_empty() => {
            return Err("--single-theme and --theme do not go together".into());
        }
        Some(theme) => {
            args.themes.insert(theme);
            args.naming = Naming::Single;
        }
        None if args.themes.is_empty() => args.themes.extend(Theme::ALL),
        None => {}
    }
    Ok(args)
}

/// The (scenario, client) pairs a run produces, in registry order.
fn selected(args: &Args) -> Vec<(&'static Scenario, Client)> {
    let mut out = Vec::new();
    for scenario in SCENARIOS {
        if !args.scenarios.is_empty() && !args.scenarios.iter().any(|n| n == scenario.name) {
            continue;
        }
        for client in Client::ALL {
            if args.clients.contains(&client) && scenario.captures_on_this_host(client) {
                out.push((scenario, client));
            }
        }
    }
    out
}

/// The selected captures this host cannot take (`LINUX_ONLY_TUI`), so a run
/// can say what it left out rather than leave the image silently missing.
fn skipped_on_this_host(args: &Args) -> Vec<(&'static Scenario, Client)> {
    let mut out = Vec::new();
    for scenario in SCENARIOS {
        if !args.scenarios.is_empty() && !args.scenarios.iter().any(|n| n == scenario.name) {
            continue;
        }
        for client in Client::ALL {
            if args.clients.contains(&client)
                && scenario.has(client)
                && !scenario.captures_on_this_host(client)
            {
                out.push((scenario, client));
            }
        }
    }
    out
}

/// The nextest filterset selecting exactly these TUI captures.
fn tui_filter(scenarios: &[&Scenario]) -> String {
    scenarios
        .iter()
        .map(|s| format!("test(={})", s.tui_test_name()))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn escape_regex(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if !ch.is_ascii_alphanumeric() && ch != ' ' && ch != '_' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// The Playwright `--grep` selecting exactly these pairs in these themes.
/// Test titles are `<client> <scenario> <theme>`; the space and the theme
/// after the name are what stop `dashboard` also selecting `dashboard-empty`.
fn playwright_grep(pairs: &[(&Scenario, Client)], themes: &BTreeSet<Theme>) -> String {
    let alternatives: Vec<String> = pairs
        .iter()
        .map(|(s, c)| escape_regex(&format!("{} {}", c.as_str(), s.name)))
        .collect();
    let themes: Vec<&str> = themes.iter().map(|t| t.as_str()).collect();
    format!(
        "(?:^|\\s)(?:{}) (?:{})$",
        alternatives.join("|"),
        themes.join("|")
    )
}

/// The value of [`THEMES_ENV`] for these themes.
fn themes_env(themes: &BTreeSet<Theme>) -> String {
    themes
        .iter()
        .map(|t| t.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

/// Every PNG a run of these pairs in these themes writes, in order.
fn expected_images(
    pairs: &[(&Scenario, Client)],
    themes: &BTreeSet<Theme>,
    naming: Naming,
) -> Vec<String> {
    let mut out = Vec::new();
    for (s, c) in pairs {
        for theme in themes {
            let file = s.themed_image_file(*c, *theme, naming);
            if !out.contains(&file) {
                out.push(file);
            }
        }
    }
    out
}

fn print_list() {
    let width = SCENARIOS.iter().map(|s| s.name.len()).max().unwrap_or(0);
    for s in SCENARIOS {
        let clients: Vec<&str> = s.clients.iter().map(|c| c.as_str()).collect();
        println!(
            "{:width$}  [{}]  {}",
            s.name,
            clients.join(", "),
            s.description
        );
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The `cargo metadata` invocation that reports cargo's effective target
/// directory. It runs from `cwd` — where the `cargo docs-screenshots` that
/// started this process ran — because that is where cargo discovers its config
/// from, so a `[build] target-dir` in a project or user `.cargo/config.toml`,
/// `CARGO_BUILD_TARGET_DIR` and `CARGO_TARGET_DIR` all resolve exactly as they
/// did for the outer build, relative values included. `--manifest-path` pins
/// the workspace; `--no-deps` keeps it from resolving the dependency graph.
fn metadata_command(cargo: &OsStr, root: &Path, cwd: &Path) -> Command {
    let mut command = Command::new(cargo);
    command
        .current_dir(cwd)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"));
    command
}

/// The `target_directory` field of `cargo metadata`'s output. Refused unless
/// absolute: the two stages run from different directories — the TUI capture
/// from the repo root, Playwright from `desktop/` — and a relative path handed
/// to both would name two places.
fn parse_target_dir(stdout: &[u8]) -> Result<PathBuf, String> {
    let metadata: serde_json::Value = serde_json::from_slice(stdout)
        .map_err(|e| format!("cargo metadata printed something that is not JSON: {e}"))?;
    let dir = metadata
        .get("target_directory")
        .and_then(|v| v.as_str())
        .ok_or("cargo metadata's output has no target_directory string")?;
    let dir = PathBuf::from(dir);
    if !dir.is_absolute() {
        return Err(format!(
            "cargo metadata reported a relative target_directory {}",
            dir.display()
        ));
    }
    Ok(dir)
}

/// Cargo's effective target directory, as cargo itself reports it. A failure
/// is an error rather than a fallback to `<repo>/target`: guessing is what
/// put the scratch files somewhere a configured build never looked.
fn target_dir(mut command: Command) -> Result<PathBuf, String> {
    let output = command.output().map_err(|e| {
        format!(
            "could not start {:?} to find the target dir: {e}",
            command.get_program()
        )
    })?;
    if !output.status.success() {
        return Err(format!(
            "`cargo metadata` failed ({}) while finding the target dir:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    parse_target_dir(&output.stdout)
}

/// This invocation's private scratch directory under the target dir: disk
/// backed, never the agent scratchpad or a tmpfs (CLAUDE.md rule 14), and
/// named by pid so two concurrent runs on one machine never share one. Created
/// empty — a leftover from a dead run that had this pid is cleared first, so a
/// stale HTML file can never be rasterized as this run's image — and removed
/// when dropped, whether the run succeeded or failed.
struct RunDir(PathBuf);

impl RunDir {
    fn create(target: &Path) -> Result<Self, String> {
        let dir = target
            .join("docs-screenshots")
            .join(format!("run-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("clear {}: {e}", dir.display()))?;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("warning: could not remove {}: {e}", self.0.display());
        }
    }
}

/// A localhost port nothing is listening on right now, for this run's
/// `vite preview`. It is released before vite binds it, so another process can
/// take it in between; the config's `--strictPort` turns that race into a
/// failed run rather than a screenshot of somebody else's server.
fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| format!("find a free localhost port: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("find a free localhost port: {e}"))
}

fn run(command: &mut Command, what: &str) -> Result<(), String> {
    eprintln!("==> {what}");
    let status = command
        .status()
        .map_err(|e| format!("{what}: could not start {:?}: {e}", command.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed ({status})"))
    }
}

fn generate(args: &Args) -> Result<Vec<PathBuf>, String> {
    let root = repo_root()
        .canonicalize()
        .map_err(|e| format!("resolve repo root: {e}"))?;
    let cwd = std::env::current_dir().map_err(|e| format!("resolve the current dir: {e}"))?;
    let out = match &args.out {
        Some(dir) => cwd.join(dir),
        None => root.join("docs").join("img"),
    };
    std::fs::create_dir_all(&out).map_err(|e| format!("create {}: {e}", out.display()))?;

    for (s, client) in skipped_on_this_host(args) {
        eprintln!(
            "note: skipping the {} image of {}: it is captured on Linux only",
            client.as_str(),
            s.name
        );
    }
    let pairs = selected(args);
    if pairs.is_empty() {
        return Err("the selection matches no scenario".into());
    }
    let tui: Vec<&Scenario> = pairs
        .iter()
        .filter(|(_, c)| *c == Client::Tui)
        .map(|(s, _)| *s)
        .collect();

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let target = target_dir(metadata_command(&cargo, &root, &cwd))?;
    let run_dir = RunDir::create(&target)?;
    let html_dir = run_dir.0.join("tui-html");
    std::fs::create_dir_all(&html_dir)
        .map_err(|e| format!("create {}: {e}", html_dir.display()))?;

    if !tui.is_empty() {
        run(
            Command::new(&cargo)
                .current_dir(&root)
                .args([
                    "nextest",
                    "run",
                    "--features",
                    "e2e",
                    "--test",
                    "e2e_docs_screenshots",
                    "--run-ignored",
                    "only",
                    "--no-fail-fast",
                    "-E",
                ])
                .arg(tui_filter(&tui))
                // Absolute, so the nested cargo builds where this one did
                // rather than resolving a relative value against the repo root.
                .env("CARGO_TARGET_DIR", &target)
                .env(TUI_HTML_DIR_ENV, &html_dir),
            "TUI capture (real binary, L2 PTY harness)",
        )?;
        for s in &tui {
            let html = html_dir.join(format!("{}-tui.html", s.name));
            if !html.is_file() {
                return Err(format!("the TUI capture did not write {}", html.display()));
            }
        }
    }

    let desktop = root.join("desktop");
    let playwright = desktop
        .join("node_modules")
        .join(".bin")
        .join(if cfg!(windows) {
            "playwright.cmd"
        } else {
            "playwright"
        });
    if !playwright.exists() {
        return Err(format!(
            "{} is missing: run `pnpm install` and `pnpm exec playwright install chromium` in desktop/",
            playwright.display()
        ));
    }
    let needs_web = pairs.iter().any(|(_, c)| *c == Client::Desktop);
    let mut playwright = Command::new(&playwright);
    playwright
        .current_dir(&desktop)
        .args(["test", "-c", "playwright.screenshots.config.ts", "--grep"])
        .arg(playwright_grep(&pairs, &args.themes))
        .env(OUT_DIR_ENV, &out)
        .env(THEMES_ENV, themes_env(&args.themes))
        .env(NAMING_ENV, args.naming.as_str())
        .env(TUI_HTML_DIR_ENV, &html_dir)
        .env(RUN_DIR_ENV, &run_dir.0)
        .env(WEB_BUILD_ENV, if needs_web { "1" } else { "0" });
    // Only the web server needs a port: a terminal-only run loads the TUI HTML
    // from `file://`, so it neither binds one nor fails for want of one. An
    // ambient value is removed too, so the config's fallback is what an unused
    // `baseURL` reads rather than whatever the caller's environment held.
    if needs_web {
        playwright.env(PORT_ENV, free_port()?.to_string());
    } else {
        playwright.env_remove(PORT_ENV);
    }
    run(&mut playwright, "rasterize (Playwright Chromium)")?;

    let mut written = Vec::new();
    for file in expected_images(&pairs, &args.themes, args.naming) {
        let png = out.join(file);
        if !png.is_file() {
            return Err(format!("expected {} was not written", png.display()));
        }
        written.push(png);
    }
    Ok(written)
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw) {
        Ok(args) => args,
        Err(message) => {
            if !message.is_empty() {
                eprintln!("error: {message}\n");
            }
            eprintln!("{USAGE}");
            return if message.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    };
    if args.list {
        print_list();
        return ExitCode::SUCCESS;
    }
    match generate(&args) {
        Ok(written) => {
            for png in written {
                println!("{}", png.display());
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(raw: &[&str]) -> Result<Args, String> {
        parse_args(&raw.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn defaults_to_every_scenario_on_both_clients() {
        let a = args(&[]).unwrap();
        assert!(!a.list);
        assert_eq!(a.clients, Client::ALL.into_iter().collect());
        let expected: usize = SCENARIOS
            .iter()
            .map(|s| {
                s.clients
                    .iter()
                    .filter(|c| s.captures_on_this_host(**c))
                    .count()
            })
            .sum();
        assert_eq!(selected(&a).len(), expected);
        let all: usize = SCENARIOS.iter().map(|s| s.clients.len()).sum();
        assert_eq!(expected + skipped_on_this_host(&a).len(), all);
        // Both themes, one file each.
        assert_eq!(a.themes, Theme::ALL.into_iter().collect());
        assert_eq!(a.naming, Naming::Paired);
        assert_eq!(
            expected_images(&selected(&a), &a.themes, a.naming).len(),
            expected * 2
        );
    }

    #[test]
    fn a_run_writes_a_light_and_a_dark_image_per_scenario_and_client() {
        let a = args(&["--scenario", "dashboard"]).unwrap();
        assert_eq!(
            expected_images(&selected(&a), &a.themes, a.naming),
            [
                "dashboard-tui-light.png",
                "dashboard-tui-dark.png",
                "dashboard-desktop-light.png",
                "dashboard-desktop-dark.png",
            ]
        );
        assert_eq!(themes_env(&a.themes), "light,dark");
        let light = args(&["--scenario", "dashboard", "--theme", "light"]).unwrap();
        assert_eq!(
            expected_images(&selected(&light), &light.themes, light.naming),
            ["dashboard-tui-light.png", "dashboard-desktop-light.png"]
        );
        assert_eq!(themes_env(&light.themes), "light");
    }

    #[test]
    fn single_theme_keeps_the_names_the_landing_and_installation_pages_use() {
        let a = args(&["--scenario", "self-upgrade", "--single-theme", "dark"]).unwrap();
        assert_eq!(a.naming, Naming::Single);
        assert_eq!(a.themes, [Theme::Dark].into_iter().collect());
        assert_eq!(
            expected_images(&selected(&a), &a.themes, a.naming),
            ["self-upgrade-tui.png", "self-upgrade-desktop.png"]
        );
        assert_eq!(themes_env(&a.themes), "dark");
        assert!(
            args(&["--single-theme", "dark", "--theme", "light"])
                .unwrap_err()
                .contains("do not go together")
        );
        assert!(
            args(&["--single-theme", "dark", "--single-theme", "light"])
                .unwrap_err()
                .contains("once")
        );
        assert!(
            args(&["--theme", "system"])
                .unwrap_err()
                .contains("unknown theme")
        );
        assert!(args(&["--single-theme"]).is_err());
    }

    #[test]
    fn narrows_by_scenario_and_client() {
        let a = args(&["--scenario", "dashboard", "--client", "desktop"]).unwrap();
        let picked = selected(&a);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].0.name, "dashboard");
        assert_eq!(picked[0].1, Client::Desktop);
    }

    #[test]
    fn rejects_unknown_input() {
        assert!(
            args(&["--scenario", "nope"])
                .unwrap_err()
                .contains("unknown scenario")
        );
        assert!(
            args(&["--client", "gui"])
                .unwrap_err()
                .contains("unknown client")
        );
        assert!(args(&["--scenario"]).is_err());
        assert!(args(&["--bogus"]).is_err());
        assert_eq!(args(&["--help"]).unwrap_err(), "");
        assert!(args(&["--", "--list"]).unwrap().list);
    }

    #[test]
    fn the_target_dir_is_read_from_cargo_metadata_and_must_be_absolute() {
        // A real absolute path rather than `/repo`, which is not absolute on
        // Windows, where `build-windows` runs this.
        let abs = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
        let json = serde_json::json!({ "packages": [], "target_directory": abs });
        assert_eq!(parse_target_dir(json.to_string().as_bytes()).unwrap(), abs);
        let relative = serde_json::json!({ "target_directory": "target" });
        assert!(
            parse_target_dir(relative.to_string().as_bytes())
                .unwrap_err()
                .contains("relative")
        );
        assert!(
            parse_target_dir(b"{}")
                .unwrap_err()
                .contains("no target_directory")
        );
        assert!(parse_target_dir(b"not json").is_err());
    }

    /// The finding this replaced: a `[build] target-dir` in `.cargo/config.toml`
    /// was ignored. Cargo resolves a relative one against the directory holding
    /// the `.cargo/` it came from, so the expected value is that directory's
    /// child — which only cargo itself would report.
    #[test]
    fn a_configured_target_dir_is_the_one_cargo_reports() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join(".cargo")).unwrap();
        std::fs::write(
            project.path().join(".cargo").join("config.toml"),
            "[build]\ntarget-dir = \"configured-target\"\n",
        )
        .unwrap();
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut command = metadata_command(&cargo, &root, project.path());
        command
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR");
        let dir = target_dir(command).unwrap();
        assert!(dir.is_absolute(), "{}", dir.display());
        assert!(
            dir.ends_with("configured-target"),
            "cargo reported {}",
            dir.display()
        );
        assert_eq!(
            dir.parent().unwrap().canonicalize().unwrap(),
            project.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn a_failing_cargo_metadata_is_an_error_not_a_fallback() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let missing = root.join("no-such-workspace");
        let err = target_dir(metadata_command(&cargo, &missing, root)).unwrap_err();
        assert!(err.contains("cargo metadata"), "{err}");
    }

    #[test]
    fn the_tui_filter_is_exact_per_test() {
        let s = [
            scenarios::find("dashboard").unwrap(),
            scenarios::find("dashboard-empty").unwrap(),
        ];
        assert_eq!(
            tui_filter(&s),
            "test(=docs_screenshot_dashboard) | test(=docs_screenshot_dashboard_empty)"
        );
    }

    #[test]
    fn the_playwright_grep_is_anchored_so_a_prefix_does_not_select_its_longer_sibling() {
        let both: BTreeSet<Theme> = Theme::ALL.into_iter().collect();
        let dashboard = scenarios::find("dashboard").unwrap();
        let grep = playwright_grep(&[(dashboard, Client::Desktop)], &both);
        assert_eq!(grep, "(?:^|\\s)(?:desktop dashboard) (?:light|dark)$");
        let empty = scenarios::find("dashboard-empty").unwrap();
        let dark: BTreeSet<Theme> = [Theme::Dark].into_iter().collect();
        let grep = playwright_grep(&[(empty, Client::Tui)], &dark);
        assert_eq!(grep, "(?:^|\\s)(?:tui dashboard\\-empty) (?:dark)$");
    }
}

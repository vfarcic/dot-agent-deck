//! The desktop app that DOT Deck's Windows installer put on a machine: how it is
//! recognised, what it is offered, how the CLI and the app find each other, and
//! what an update does when it works and when it does not (PRD #2829).
//!
//! The rules are portable, so these run on every platform. What Windows itself
//! does is in CI's `build-windows-desktop`
//! (`.github/scripts/windows-desktop-update.ps1`).

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::detect::{self, CopyKind, InstallMethod, Installation, Platform};
use super::discover::{self, OtherCopy};
use super::plan::{self, PlanAction, PlanOptions, render_lines};
use super::test_host::{FakeHost, fail, ok};
use super::verify::ProvenanceCheck;
use super::{
    CommandOutput, Host, InstallerLeft, Outcome, ReleaseSource, UpgradeError, WINDOWS_APP_EXE,
    WINDOWS_CLI_EXE, WINDOWS_UNINSTALL_KEY, execute, timed_out, verify,
};

const ASSET: &str = "dot-agent-deck-desktop-windows-amd64.exe";

/// A folder that is absolute to `Path` on the platform the tests run on.
fn folder(rest: &str) -> String {
    format!("{}{rest}", if cfg!(windows) { "C:/" } else { "/c/" })
}

/// `name` in `dir`, spelled as the code under test joins them, because the fake
/// machine knows a command by its text.
fn file(dir: &str, name: &str) -> String {
    Path::new(dir).join(name).display().to_string()
}

fn app_dir() -> String {
    folder("Users/me/AppData/Local/DOT Deck")
}

fn registered(host: FakeHost, dir: &str) -> FakeHost {
    host.registry(
        WINDOWS_UNINSTALL_KEY,
        "InstallLocation",
        &format!("\"{dir}\""),
    )
}

/// A machine with the app installed by the installer, and its CLI beside it.
fn installed() -> FakeHost {
    let dir = app_dir();
    registered(FakeHost::new(), &dir)
        .exe(&file(&dir, WINDOWS_APP_EXE))
        .deck(&file(&dir, WINDOWS_CLI_EXE), "0.45.0")
        .writable(&dir)
}

fn inspect(host: &FakeHost, copy: CopyKind, exe: &str, published: bool) -> Installation {
    detect::inspect_with(
        host,
        copy,
        Path::new(exe),
        "0.45.0",
        None,
        Some(Platform::WindowsAmd64),
        published,
    )
}

fn options(staging_root: &Path) -> PlanOptions {
    PlanOptions {
        staging_root: staging_root.to_path_buf(),
        can_prompt_for_privilege: true,
        provenance: ProvenanceCheck::Unavailable {
            reason: verify::GH_NOT_INSTALLED.into(),
        },
    }
}

/// Scenario: the installed app and the CLI beside it are inspected, each as
/// either copy, with the registered folder spelled in another case. Both are the
/// desktop app, and updating runs the installer: neither is ever a downloaded
/// CLI, although their folder is writable.
#[test]
fn the_app_and_the_cli_beside_it_are_one_install_that_the_installer_updates() {
    let dir = app_dir();
    for registered_as in [dir.clone(), format!("{}/", dir.to_uppercase())] {
        let host = registered(installed(), &registered_as);
        for file in [WINDOWS_APP_EXE, WINDOWS_CLI_EXE] {
            for copy in [CopyKind::Desktop, CopyKind::Cli] {
                let found = inspect(&host, copy, &format!("{dir}/{file}"), true);
                assert_eq!(found.copy, CopyKind::Desktop, "{file}");
                assert_eq!(
                    found.method,
                    InstallMethod::DesktopWindows {
                        dir: PathBuf::from(&dir),
                        registered: true
                    },
                    "{file}"
                );
                let plan = plan::plan(&found, &"0.46.0".into(), &options(Path::new("/s")));
                assert_eq!(
                    plan.action,
                    PlanAction::RunInstaller {
                        dir: PathBuf::from(&dir),
                        asset: ASSET.into()
                    }
                );
                assert_eq!(
                    plan.confirm_question().as_deref(),
                    Some("Upgrade DOT Deck (desktop app) to v0.46.0?")
                );
                let text = plan.text();
                for said in [
                    ASSET,
                    "DOT Deck then restarts to run v0.46.0",
                    "Its checksum is checked",
                    "Build provenance will NOT be checked",
                ] {
                    assert!(text.contains(said), "{said}: {text}");
                }
            }
        }
    }
}

/// Scenario: the app runs from a folder the installer did not register, with the
/// CLI beside it, alone, and under another file name. It is not replaced, by the
/// CLI's asset least of all: the plan names the installer to download.
#[test]
fn an_app_the_installer_did_not_put_there_is_not_replaced() {
    let dir = folder("tools/deck");
    let plain = || registered(FakeHost::new(), &app_dir()).writable(&dir);
    let app = file(&dir, WINDOWS_APP_EXE);
    let renamed = format!("{dir}/deck.exe");
    for (host, exe) in [
        (plain().exe(&app), &app),
        (FakeHost::new().writable(&dir).exe(&app), &app),
        (plain().exe(&renamed), &renamed),
    ] {
        let found = inspect(&host, CopyKind::Desktop, exe, true);
        assert_eq!(
            found.method,
            InstallMethod::DesktopWindows {
                dir: PathBuf::from(&dir),
                registered: false
            }
        );
        let plan = plan::plan(&found, &"0.46.0".into(), &options(Path::new("/s")));
        assert!(!plan.is_actionable());
        let text = plan.text();
        assert!(
            text.contains("was not put there by DOT Deck's installer"),
            "{text}"
        );
        assert!(
            text.contains(&format!("/v0.46.0/{ASSET} and run it.")),
            "{text}"
        );
        assert!(!text.contains("dot-agent-deck-windows-amd64.exe"), "{text}");
    }
}

/// Scenario: a downloaded CLI in a folder of its own, and a CLI built from source
/// with the app built beside it, are inspected. The first is still a downloaded
/// CLI, and neither belongs to the app.
#[test]
fn a_cli_that_is_not_the_apps_stays_a_cli() {
    let dir = folder("tools");
    let exe = file(&dir, WINDOWS_CLI_EXE);
    let host = installed().exe(&exe).writable(&dir);
    let found = inspect(&host, CopyKind::Cli, &exe, true);
    assert_eq!(found.copy, CopyKind::Cli);
    assert!(matches!(
        found.method,
        InstallMethod::DownloadedWritable { .. }
    ));

    let dir = folder("src/deck/target/release");
    let exe = file(&dir, WINDOWS_CLI_EXE);
    let host = FakeHost::new().exe(&exe).exe(&file(&dir, WINDOWS_APP_EXE));
    for published in [true, false] {
        assert_eq!(
            inspect(&host, CopyKind::Cli, &exe, published).copy,
            CopyKind::Cli
        );
    }
}

/// Scenario: while no release has a Windows build, the installed app is told so,
/// and offers nothing. The CLI beside it is still the app's.
#[test]
fn without_published_builds_the_installed_app_offers_nothing() {
    let exe = file(&app_dir(), WINDOWS_CLI_EXE);
    let found = inspect(&installed(), CopyKind::Cli, &exe, false);
    assert_eq!(found.copy, CopyKind::Desktop);
    assert_eq!(found.method, InstallMethod::NoWindowsBuilds);
    let plan = plan::plan(&found, &"0.46.0".into(), &options(Path::new("/s")));
    assert!(!plan.is_actionable());
    assert!(
        plan.text()
            .contains("No Windows builds of DOT Deck are published")
    );
}

/// Scenario: a CLI on Windows looks for the desktop app: installed, never
/// installed, and registered with its files gone. Found, it is the app at the
/// version its bundled CLI reports, and comes before the CLI in what is offered.
#[test]
fn the_cli_finds_the_installed_app() {
    for platform in [Platform::WindowsAmd64, Platform::WindowsArm64] {
        let OtherCopy::Found(app) = discover::find_desktop(&installed(), Some(platform)) else {
            panic!("the installed app was not found");
        };
        assert_eq!(app.copy, CopyKind::Desktop);
        assert_eq!(app.version, "0.45.0");
        assert_eq!(app.executable, Path::new(&app_dir()).join(WINDOWS_CLI_EXE));
        let mut cli = (*app).clone();
        cli.copy = CopyKind::Cli;
        let order: Vec<_> = discover::app_first(&cli, Some(&app))
            .iter()
            .map(|copy| copy.copy)
            .collect();
        assert_eq!(order, [CopyKind::Desktop, CopyKind::Cli]);

        for host in [FakeHost::new(), registered(FakeHost::new(), &app_dir())] {
            assert_eq!(
                discover::find_desktop(&host, Some(platform)),
                OtherCopy::NotFound
            );
        }
    }
}

/// Scenario: the app looks for a CLI with its own folder first on `PATH`, then a
/// folder with a file that has no `.exe`, then one with a real CLI. The bundled
/// CLI is never offered as a separate one, and the separate one is found.
#[test]
fn the_app_finds_a_separate_cli_and_never_the_one_beside_it() {
    let (unix, tools) = (folder("unix"), folder("tools"));
    let host = installed()
        .deck(&file(&unix, "dot-agent-deck"), "0.44.0")
        .deck(&file(&tools, WINDOWS_CLI_EXE), "0.44.0")
        .writable(&tools);
    let running = inspect(
        &host,
        CopyKind::Desktop,
        &file(&app_dir(), WINDOWS_APP_EXE),
        true,
    );
    let search = |dirs: &[&str]| {
        let path = std::env::join_paths(dirs).unwrap();
        discover::other_copy(&host, &running, Some(&path))
    };
    let app = app_dir();
    assert_eq!(search(&[&app, &unix]), OtherCopy::NotFound);
    let OtherCopy::Found(cli) = search(&[&app, &unix, &tools]) else {
        panic!("the separate CLI was not found");
    };
    assert_eq!(cli.copy, CopyKind::Cli);
    assert_eq!(cli.version, "0.44.0");
    assert_eq!(cli.executable, Path::new(&tools).join(WINDOWS_CLI_EXE));
}

type Setup = Box<dyn Fn(&Path) -> std::io::Result<CommandOutput> + Send + Sync>;

/// A machine whose app is real files in `dir`, on which running the downloaded
/// installer does what `setup` does. A program's version is its file's text.
struct Machine {
    inner: FakeHost,
    dir: PathBuf,
    setup: Setup,
    ran: Mutex<Vec<String>>,
    cancelled: AtomicBool,
    /// Whether writing to the registry fails.
    registry_is_read_only: bool,
}

const OLD: &str = "0.45.0";
const NEW: &str = "0.46.0";

impl Machine {
    fn new(
        root: &Path,
        setup: impl Fn(&Path) -> std::io::Result<CommandOutput> + Send + Sync + 'static,
    ) -> Self {
        let dir = root.join("DOT Deck");
        std::fs::create_dir(&dir).unwrap();
        for name in [WINDOWS_APP_EXE, WINDOWS_CLI_EXE] {
            std::fs::write(dir.join(name), OLD).unwrap();
        }
        let text = dir.to_str().unwrap();
        Self {
            inner: registered(FakeHost::new(), text)
                .registry(WINDOWS_UNINSTALL_KEY, "DisplayVersion", OLD)
                .exe(dir.join(WINDOWS_APP_EXE).to_str().unwrap()),
            dir,
            setup: Box::new(setup),
            ran: Mutex::default(),
            cancelled: AtomicBool::new(false),
            registry_is_read_only: false,
        }
    }

    fn register(&self, version: &str) {
        self.inner.registry.lock().unwrap().insert(
            (WINDOWS_UNINSTALL_KEY.into(), "DisplayVersion".into()),
            version.into(),
        );
    }

    /// Leave Windows' list of apps without a version for the app.
    fn unregister_version(&self) {
        self.inner
            .registry
            .lock()
            .unwrap()
            .remove(&(WINDOWS_UNINSTALL_KEY.into(), "DisplayVersion".into()));
    }

    /// Update the app from a release whose installer hashes to what `manifest`
    /// says, as both clients do.
    fn update(&self, root: &Path, manifest: &str) -> Result<Outcome, UpgradeError> {
        let found = detect::inspect_with(
            self,
            CopyKind::Desktop,
            &self.dir.join(WINDOWS_APP_EXE),
            OLD,
            None,
            Some(Platform::WindowsAmd64),
            true,
        );
        let staging = root.join("staging");
        let plan = plan::plan(&found, &NEW.into(), &options(&staging));
        let base = serve(manifest.to_string());
        let source = ReleaseSource {
            api_url: String::new(),
            list_url: String::new(),
            download_base: base,
        };
        let result = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(execute::execute(self, &plan, &source, &staging));
        assert_eq!(
            std::fs::read_dir(&staging).unwrap().count(),
            0,
            "the download is removed whatever happened"
        );
        result
    }

    fn holds(&self) -> [String; 2] {
        [WINDOWS_APP_EXE, WINDOWS_CLI_EXE]
            .map(|name| std::fs::read_to_string(self.dir.join(name)).unwrap_or_default())
    }

    fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap().clone()
    }
}

impl Host for Machine {
    fn run_within(
        &self,
        program: &Path,
        args: &[&OsStr],
        _: Duration,
    ) -> std::io::Result<CommandOutput> {
        let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
        if program.file_name() == Some(OsStr::new(ASSET)) {
            assert_eq!(std::fs::read(program)?, SETUP);
            self.ran.lock().unwrap().push(args.join(" "));
            return (self.setup)(&self.dir);
        }
        assert_eq!(args, ["--version"], "{}", program.display());
        Ok(ok(&format!(
            "dot-agent-deck {}\n",
            std::fs::read_to_string(program)?
        )))
    }
    fn registry_string(&self, key: &str, name: &str) -> Option<String> {
        self.inner.registry_string(key, name)
    }
    fn set_registry_string(
        &self,
        key: &str,
        name: &str,
        text: Option<&str>,
    ) -> std::io::Result<()> {
        if self.registry_is_read_only {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        self.inner.set_registry_string(key, name, text)
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
    fn find_program(&self, _: &str) -> Option<PathBuf> {
        None
    }
    fn is_executable(&self, path: &Path) -> bool {
        path.is_file()
    }
    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        Some(path.to_path_buf())
    }
    fn dir_writable(&self, _: &Path) -> bool {
        true
    }
    fn home(&self) -> Option<PathBuf> {
        None
    }
    fn is_wsl(&self) -> bool {
        false
    }
}

const SETUP: &[u8] = b"the installer of 0.46.0";

fn good_manifest() -> String {
    format!("{}  {ASSET}\n", verify::sha256_hex(SETUP))
}

/// Serve release 0.46.0: its installer, and `manifest` as its desktop checksums.
fn serve(manifest: String) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                header.clear();
            }
            let path = request.split_whitespace().nth(1).unwrap_or_default();
            let body = if path == format!("/v{NEW}/{ASSET}") {
                Some(SETUP.to_vec())
            } else if path == format!("/v{NEW}/checksums-desktop.txt") {
                Some(manifest.clone().into_bytes())
            } else {
                None
            };
            let status = if body.is_some() {
                "200 OK"
            } else {
                "404 Not Found"
            };
            let body = body.unwrap_or_default();
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
            let _ = reader.read_to_end(&mut Vec::new());
        }
    });
    base
}

fn aside(dir: &Path, name: &str, digit: char) -> PathBuf {
    let stem = name.strip_suffix(".exe").unwrap();
    dir.join(format!("{stem}.old-{}.exe", digit.to_string().repeat(16)))
}

/// Put `version` in place of both programs, setting the old ones aside.
fn replace_both(dir: &Path, version: &str) {
    for name in [WINDOWS_APP_EXE, WINDOWS_CLI_EXE] {
        std::fs::rename(dir.join(name), aside(dir, name, 'a')).unwrap();
        std::fs::write(dir.join(name), version).unwrap();
    }
}

fn exited(code: i32) -> std::io::Result<CommandOutput> {
    Ok(CommandOutput {
        code: Some(code),
        ..fail("")
    })
}

/// Scenario: the installed app is updated from a release server. The verified
/// installer runs once, silently and as an update, both programs are the new
/// version, and the app is told to relaunch.
#[test]
fn an_update_runs_the_verified_installer_and_asks_for_a_relaunch() {
    let root = tempfile::tempdir().unwrap();
    let mut machine = Machine::new(root.path(), |_| unreachable!());
    let registry = machine.inner.registry.clone();
    machine.setup = Box::new(move |dir| {
        replace_both(dir, NEW);
        registry.lock().unwrap().insert(
            (WINDOWS_UNINSTALL_KEY.into(), "DisplayVersion".into()),
            NEW.into(),
        );
        exited(0).map(|output| CommandOutput {
            success: true,
            ..output
        })
    });
    let outcome = machine.update(root.path(), &good_manifest()).unwrap();
    assert_eq!(machine.ran(), ["/S /UPDATE"]);
    assert_eq!(machine.holds(), [NEW, NEW]);
    assert!(outcome.installed());
    assert_eq!(
        outcome.app_relaunch_notice().as_deref(),
        Some("DOT Deck v0.46.0 is installed. Relaunch to run it.")
    );
    assert!(outcome.lines()[0].starts_with("Replaced "));
}

/// Scenario: the release's checksum file has another hash for the installer, or
/// no entry for it. The installer never runs, and the message is the one every
/// platform shows.
#[test]
fn a_wrong_or_missing_checksum_never_runs_the_installer() {
    for (manifest, said) in [
        (
            format!("{}  {ASSET}\n", "0".repeat(64)),
            "does not match checksums-desktop.txt",
        ),
        (String::new(), "checksums-desktop.txt has no entry for"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let machine = Machine::new(root.path(), |_| unreachable!("it was run"));
        let error = machine.update(root.path(), &manifest).unwrap_err();
        let text = error.to_string();
        assert!(text.contains(said), "{text}");
        assert!(text.ends_with("Nothing was changed."), "{text}");
        assert!(machine.ran().is_empty());
        assert_eq!(machine.holds(), [OLD, OLD]);
    }
}

/// Scenario: the network is gone when the update starts. It says what could not
/// be downloaded, and the app is as it was.
#[test]
fn without_a_network_nothing_is_changed() {
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::new(root.path(), |_| unreachable!("it was run"));
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let found = detect::inspect_with(
        &machine,
        CopyKind::Desktop,
        &machine.dir.join(WINDOWS_APP_EXE),
        OLD,
        None,
        Some(Platform::WindowsAmd64),
        true,
    );
    let staging = root.path().join("staging");
    let plan = plan::plan(&found, &NEW.into(), &options(&staging));
    let source = ReleaseSource {
        api_url: String::new(),
        list_url: String::new(),
        download_base: base,
    };
    let error = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(execute::execute(&machine, &plan, &source, &staging))
        .unwrap_err();
    assert!(matches!(error, UpgradeError::Download { .. }), "{error}");
    assert_eq!(machine.holds(), [OLD, OLD]);
}

/// Scenario: the installer is cancelled, stops, finds a file in use, ends with
/// another code, or is not started by Windows at all. Each time the message says
/// which it was and that nothing was changed, and names the file to download.
#[test]
fn a_refused_or_failed_installer_leaves_the_old_app_and_says_why() {
    let cases: [(Setup, &str); 5] = [
        (Box::new(|_: &Path| exited(1)), "it was cancelled"),
        (
            Box::new(|_: &Path| exited(2)),
            "it stopped before it finished",
        ),
        (
            Box::new(|_: &Path| exited(3)),
            "it could not replace a file in",
        ),
        (Box::new(|_: &Path| exited(9)), "exit 9"),
        (
            Box::new(|_: &Path| Err(std::io::ErrorKind::PermissionDenied.into())),
            "Windows did not start it",
        ),
    ];
    for (setup, said) in cases {
        let root = tempfile::tempdir().unwrap();
        let mut machine = Machine::new(root.path(), |_| unreachable!());
        machine.setup = setup;
        let error = machine.update(root.path(), &good_manifest()).unwrap_err();
        let text = error.to_string();
        assert!(
            text.starts_with("DOT Deck's installer did not install v0.46.0: "),
            "{text}"
        );
        assert!(text.contains(said), "{said}: {text}");
        assert!(text.ends_with("Nothing was changed."), "{text}");
        assert!(!error.may_still_be_running());
        let instead = render_lines(&error.fallback()).join("\n");
        assert!(
            instead.contains(&format!("{ASSET} and run it.")),
            "{instead}"
        );
        assert_eq!(machine.holds(), [OLD, OLD]);
    }
}

/// Scenario: the installer is ended half way, once with one program replaced and
/// the other missing, once with a half-written one, each time after it wrote the
/// new version to Windows' list of apps, which had listed the old version or
/// none. The programs it had set aside and what the list said are put back, and
/// an older file set aside before is not taken for them.
#[test]
fn an_installer_ended_half_way_is_undone() {
    for (half_written, listed) in [(false, Some(OLD)), (true, Some(OLD)), (false, None)] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = Machine::new(root.path(), |_| unreachable!());
        if listed.is_none() {
            machine.unregister_version();
        }
        let registry = machine.inner.registry.clone();
        machine.setup = Box::new(move |dir| {
            std::fs::write(aside(dir, WINDOWS_CLI_EXE, 'b'), "0.44.0").unwrap();
            registry.lock().unwrap().insert(
                (WINDOWS_UNINSTALL_KEY.into(), "DisplayVersion".into()),
                NEW.into(),
            );
            replace_both(dir, NEW);
            let app = dir.join(WINDOWS_APP_EXE);
            if half_written {
                std::fs::write(app, "0.4").unwrap();
            } else {
                std::fs::remove_file(app).unwrap();
            }
            Err(timed_out(Duration::from_secs(900), true))
        });
        let error = machine.update(root.path(), &good_manifest()).unwrap_err();
        assert!(
            error.to_string().ends_with("Nothing was changed."),
            "{error}"
        );
        assert_eq!(machine.holds(), [OLD, OLD]);
        assert_eq!(
            machine
                .registry_string(WINDOWS_UNINSTALL_KEY, "DisplayVersion")
                .as_deref(),
            listed
        );
    }
}

/// Scenario: the installer is ended half way through replacing Microsoft's console
/// files, once over a version that had them and once over one that had none. The
/// old ones are put back, and where there were none none is left.
#[test]
fn the_console_files_of_an_installer_ended_half_way_are_undone() {
    use super::replace_running::{CONPTY_DLL, CONSOLE_EXE};
    for had_them in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let machine = Machine::new(root.path(), move |dir| {
            replace_both(dir, NEW);
            for (name, stem) in [
                (CONPTY_DLL, "dot-agent-deck-conpty"),
                (CONSOLE_EXE, "dot-agent-deck-console"),
            ] {
                if had_them {
                    let aside = format!("{stem}.old-{}.exe", "a".repeat(16));
                    std::fs::rename(dir.join(name), dir.join(aside)).unwrap();
                }
            }
            std::fs::write(dir.join(CONPTY_DLL), "half").unwrap();
            Err(timed_out(Duration::from_secs(900), true))
        });
        let dir = machine.dir.clone();
        if had_them {
            for name in [CONPTY_DLL, CONSOLE_EXE] {
                std::fs::write(dir.join(name), format!("old {name}")).unwrap();
            }
        }
        let error = machine.update(root.path(), &good_manifest()).unwrap_err();
        assert!(
            error.to_string().ends_with("Nothing was changed."),
            "{error}"
        );
        assert_eq!(machine.holds(), [OLD, OLD]);
        for name in [CONPTY_DLL, CONSOLE_EXE] {
            assert_eq!(
                std::fs::read_to_string(dir.join(name)).ok(),
                had_them.then(|| format!("old {name}")),
                "{name}"
            );
        }
    }
}

/// Scenario: a console file cannot be read when the update starts, and the
/// installer then fails. The file was there, so it stays, and the message names it
/// instead of saying that nothing was changed. A folder at its name stands in for
/// a file that cannot be read.
#[test]
fn a_console_file_that_could_not_be_read_is_not_removed() {
    use super::replace_running::CONPTY_DLL;
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::new(root.path(), |dir| {
        std::fs::remove_dir(dir.join(CONPTY_DLL)).unwrap();
        std::fs::write(dir.join(CONPTY_DLL), "there").unwrap();
        exited(2)
    });
    let file = machine.dir.join(CONPTY_DLL);
    std::fs::create_dir(&file).unwrap();
    let error = machine.update(root.path(), &good_manifest()).unwrap_err();
    let text = error.to_string();
    assert_eq!(std::fs::read_to_string(file).ok().as_deref(), Some("there"));
    assert!(text.contains("conpty.dll could not be read"), "{text}");
    assert!(!text.contains("Nothing was changed"), "{text}");
}

/// Scenario: the installer fails after it wrote a console file the previous version
/// did not have, and that file cannot be removed. The message says that it is still
/// there, not that nothing was changed. A folder at its name stands in for a file
/// that cannot be removed.
#[test]
fn a_new_console_file_that_cannot_be_removed_is_named() {
    use super::replace_running::CONPTY_DLL;
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::new(root.path(), |dir| {
        std::fs::create_dir(dir.join(CONPTY_DLL)).unwrap();
        exited(2)
    });
    let error = machine.update(root.path(), &good_manifest()).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("conpty.dll"), "{text}");
    assert!(text.contains("could not be removed"), "{text}");
    assert!(!text.contains("Nothing was changed"), "{text}");
}

/// Scenario: on Windows, another program holds a console file open without letting
/// anyone read it when the update starts, and lets go before the installer fails.
/// The file could be removed by then, and stays, and the message names it.
#[cfg(windows)]
#[test]
fn a_console_file_locked_against_reading_is_not_removed() {
    use super::replace_running::CONPTY_DLL;
    use std::os::windows::fs::OpenOptionsExt;
    let root = tempfile::tempdir().unwrap();
    let held = std::sync::Arc::new(Mutex::new(None));
    let release = held.clone();
    let machine = Machine::new(root.path(), move |_| {
        drop(release.lock().unwrap().take().expect("the file was held"));
        exited(2)
    });
    let file = machine.dir.join(CONPTY_DLL);
    std::fs::write(&file, "there").unwrap();
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    *held.lock().unwrap() = Some(locked);
    let error = machine.update(root.path(), &good_manifest()).unwrap_err();
    let text = error.to_string();
    assert_eq!(std::fs::read_to_string(file).ok().as_deref(), Some("there"));
    assert!(text.contains("conpty.dll could not be read"), "{text}");
    assert!(!text.contains("Nothing was changed"), "{text}");
}

/// Scenario: on Windows, the installer fails after it wrote a console file the
/// previous version did not have, and another program holds that file open so that
/// it cannot be deleted. The message names it and says that it is still there.
#[cfg(windows)]
#[test]
fn a_new_console_file_locked_against_deletion_is_named() {
    use super::replace_running::CONPTY_DLL;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let root = tempfile::tempdir().unwrap();
    let held = std::sync::Arc::new(Mutex::new(None));
    let hold = held.clone();
    let machine = Machine::new(root.path(), move |dir| {
        let file = dir.join(CONPTY_DLL);
        std::fs::write(&file, "new").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&file)
            .unwrap();
        *hold.lock().unwrap() = Some(locked);
        exited(2)
    });
    let error = machine.update(root.path(), &good_manifest()).unwrap_err();
    drop(held.lock().unwrap().take().expect("the installer ran"));
    let text = error.to_string();
    assert_eq!(
        std::fs::read_to_string(machine.dir.join(CONPTY_DLL)).unwrap(),
        "new"
    );
    assert!(
        text.contains("conpty.dll is new and could not be removed"),
        "{text}"
    );
    assert!(!text.contains("Nothing was changed"), "{text}");
}

/// Scenario: the installer is ended after it wrote the new version to Windows'
/// list of apps, which then cannot be written. The message says what the list has
/// wrong, not that nothing was changed, whether the list named the old version
/// before or none.
#[test]
fn a_listed_version_that_cannot_be_put_back_is_named() {
    for (listed, said) in [
        (
            true,
            "Windows' list of installed apps does not say v0.45.0 any more",
        ),
        (
            false,
            "Windows' list of installed apps says v0.46.0 now, and gave no version before",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut machine = Machine::new(root.path(), |_| unreachable!());
        machine.registry_is_read_only = true;
        if !listed {
            machine.unregister_version();
        }
        let registry = machine.inner.registry.clone();
        machine.setup = Box::new(move |dir| {
            replace_both(dir, NEW);
            registry.lock().unwrap().insert(
                (WINDOWS_UNINSTALL_KEY.into(), "DisplayVersion".into()),
                NEW.into(),
            );
            Err(timed_out(Duration::from_secs(900), true))
        });
        let error = machine.update(root.path(), &good_manifest()).unwrap_err();
        let text = error.to_string();
        assert!(text.contains(said), "{text}");
        assert!(!text.contains("Nothing was changed"), "{text}");
        assert_eq!(machine.holds(), [OLD, OLD]);
    }
}

/// Scenario: the installer's failure leaves no copy of the old CLI. The message
/// says what is gone and to install again, not that nothing was changed.
#[test]
fn a_program_that_cannot_be_put_back_is_named() {
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::new(root.path(), |dir| {
        std::fs::remove_file(dir.join(WINDOWS_CLI_EXE)).unwrap();
        exited(2)
    });
    let error = machine.update(root.path(), &good_manifest()).unwrap_err();
    let text = error.to_string();
    assert!(text.contains("dot-agent-deck.exe is gone"), "{text}");
    assert!(text.ends_with("Install DOT Deck again."), "{text}");
    assert!(!text.contains("Nothing was changed"), "{text}");
}

/// Scenario: the installer outlives its bound and cannot be stopped. Its files
/// are left alone, nothing is offered to run beside it, and the error says it may
/// still be running.
#[test]
fn an_installer_that_may_still_run_is_left_alone() {
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::new(root.path(), |dir| {
        replace_both(dir, "half");
        Err(timed_out(Duration::from_secs(900), false))
    });
    let error = machine.update(root.path(), &good_manifest()).unwrap_err();
    assert!(error.may_still_be_running());
    assert!(matches!(
        &error,
        UpgradeError::InstallerFailed {
            left: InstallerLeft::MayStillBeRunning,
            ..
        }
    ));
    assert!(error.fallback().is_empty());
    assert_eq!(machine.holds(), ["half", "half"]);
}

/// Scenario: the installer says it finished, but the CLI is another version, or
/// Windows' list of apps still has the old one. Neither counts as an upgrade.
#[test]
fn an_installed_version_that_is_not_the_release_is_no_upgrade() {
    for (written, listed) in [("0.45.9", NEW), (NEW, OLD)] {
        let root = tempfile::tempdir().unwrap();
        let machine = Machine::new(root.path(), move |dir| {
            replace_both(dir, written);
            Ok(ok(""))
        });
        machine.register(listed);
        let error = machine.update(root.path(), &good_manifest()).unwrap_err();
        assert!(
            matches!(error, UpgradeError::InstallerMismatch { .. }),
            "{error}"
        );
    }
}

/// Scenario: the user cancels after the download and before the installer starts.
/// It is not started.
#[test]
fn a_cancelled_update_does_not_start_the_installer() {
    let root = tempfile::tempdir().unwrap();
    let machine = Machine::new(root.path(), |_| unreachable!("it was run"));
    machine.cancelled.store(true, Ordering::SeqCst);
    let error = machine.update(root.path(), &good_manifest()).unwrap_err();
    assert!(matches!(error, UpgradeError::Cancelled), "{error}");
    assert_eq!(machine.holds(), [OLD, OLD]);
}

//! PRD #143 — `dot-agent-deck daemon install` / `daemon uninstall`: run the
//! daemon as a user service, so it starts at login (or boot, with systemd
//! lingering) and comes back after a crash or an upgrade restart.
//!
//! The service is a systemd user unit on Linux, a launchd LaunchAgent on
//! macOS, and a per-user Task Scheduler logon task on Windows (PRD #164
//! D5-a). The unit and the plist are generated here rather than copied from
//! the docs,
//! because the recipes they replace failed on the one host-specific value they
//! hardcoded: the binary's path. [`crate::platform::paths::durable_binary_path`]
//! already answers "which path goes into another program's persistent
//! configuration" for agent hooks, and the unit or plist is exactly that.
//!
//! Three properties the rest of this module is built around:
//!
//! - **Neither command stops a running daemon.** Stopping a daemon stops its
//!   agents, and that is `daemon stop`'s decision to make (issue #770), not a
//!   side effect of installing. [`plan_install`] starts the service only when
//!   no daemon answers at the endpoint, and never restarts an active one;
//!   [`plan_uninstall`] disables and removes the file and leaves a running
//!   daemon alone.
//! - **Restart on failure, not on every exit.** A crash, a kill and the
//!   upgrade restart (`SUPERVISED_RESTART_EXIT`, see
//!   [`crate::daemon_restart`]) bring the daemon back; `daemon stop` and the
//!   TUI's **Stop** exit 0 and stay stopped, on both platforms.
//! - **The service listens where the installing shell looks.** The endpoint
//!   overrides that shell has set are written into the service
//!   ([`carried_env`]), and `install` waits for the started daemon to answer
//!   at this shell's endpoint before it reports success.
//!
//! The launchd half has not been run on a Mac; see the PRD's Decisions.
//!
//! **Windows.** Task Scheduler cannot set a task's environment or restart a
//! process that exited with an error, so the task runs `daemon supervise`
//! ([`crate::daemon_supervise`]), which does both, rather than `daemon serve`
//! itself. The task definition is rendered as Task Scheduler XML
//! ([`render_task_xml`]), the only `schtasks` input that can lift the
//! three-day execution time limit and the battery stops, and registered with
//! `schtasks /Create /XML` ([`task_install_steps`]). It runs as the user, at
//! the user's logon, with a limited token and no stored password, so it needs
//! no administrator rights.

use std::path::{Path, PathBuf};

/// The systemd user unit's name, which the docs and the upgrade
/// troubleshooting already use.
pub const SYSTEMD_UNIT: &str = "dot-agent-deck.service";

/// The published page the generated unit points at: its HTML form, since
/// `systemctl status` shows it to a person.
pub const DOCS_URL: &str = "https://deck.devopstoolkit.ai/docs/daemon-service/";

/// The LaunchAgent's label, and its plist's file stem.
pub const LAUNCHD_LABEL: &str = "ai.devopstoolkit.dot-agent-deck";

/// Written into every service: a supervised daemon with no agents must not
/// exit on the idle timer, or the service manager would be left with nothing
/// running (systemd) or start it again over and over (launchd).
pub const IDLE_SHUTDOWN_ENV: (&str, &str) = ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0");

/// The installing shell's variables a service needs so that its daemon finds
/// the same endpoints, files and state as one started from that shell: the
/// path overrides a daemon reads (`docs/configuration.md`, "Paths and
/// endpoints", less the client-only ones) and the XDG directories they
/// default under. Credentials are deliberately not here: `daemon install`
/// does not copy them into the service file.
pub const CARRIED_ENV: &[&str] = &[
    "DOT_AGENT_DECK_SOCKET",
    "DOT_AGENT_DECK_ATTACH_SOCKET",
    "DOT_AGENT_DECK_STATE_DIR",
    "DOT_AGENT_DECK_CONFIG",
    "DOT_AGENT_DECK_SESSION",
    "DOT_AGENT_DECK_SCHEDULES",
    "DOT_AGENT_DECK_CONFIG_GEN_STATE",
    "DOT_AGENT_DECK_STAR_PROMPT",
    "DOT_AGENT_DECK_FEATURES_CONFIG",
    "DOT_AGENT_DECK_BIN",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
];

/// Non-path overrides saved from the installing shell. Keep these separate
/// from [`CARRIED_ENV`], whose values must be absolute paths; their consumers
/// interpret the scalar values when the daemon uses them.
pub const CARRIED_SCALAR_ENV: &[&str] = &[
    crate::doorbell_switch::CLAUDE_ENV,
    crate::doorbell_switch::CODEX_ENV,
    crate::doorbell_switch::ANTIGRAVITY_ENV,
];

/// The service manager `daemon install` targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceManager {
    Systemd,
    Launchd,
    /// A per-user Task Scheduler task triggered at the user's logon.
    TaskScheduler,
}

impl ServiceManager {
    /// This platform's manager, or `None` where `daemon install` is not
    /// supported. WSL is Linux here.
    pub fn for_this_platform() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(Self::Launchd)
        } else if cfg!(target_os = "linux") {
            Some(Self::Systemd)
        } else if cfg!(windows) {
            Some(Self::TaskScheduler)
        } else {
            None
        }
    }

    /// Where the unit or plist lives: `$XDG_CONFIG_HOME/systemd/user/`
    /// (default `~/.config`) for systemd, `~/Library/LaunchAgents/` for
    /// launchd. Task Scheduler keeps its task definitions itself; the XML
    /// `install` registers is written beside the daemon's other files, under
    /// `home`'s `AppData\Local\dot-agent-deck`, for a person to read.
    pub fn service_file(self, home: &Path, xdg_config_home: Option<&Path>) -> PathBuf {
        match self {
            Self::TaskScheduler => home
                .join("AppData")
                .join("Local")
                .join("dot-agent-deck")
                .join(TASK_XML_FILE),
            Self::Systemd => xdg_config_home
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home.join(".config"))
                .join("systemd")
                .join("user")
                .join(SYSTEMD_UNIT),
            Self::Launchd => home
                .join("Library")
                .join("LaunchAgents")
                .join(format!("{LAUNCHD_LABEL}.plist")),
        }
    }

    /// The variables carried from the installing shell, beyond
    /// [`CARRIED_ENV`]. systemd sets the service's own `XDG_RUNTIME_DIR`, and
    /// a value from the shell could only be staler than it. launchd sets
    /// neither that nor, reliably, `TMPDIR`, which the sockets fall back to.
    fn extra_carried_env(self) -> &'static [&'static str] {
        match self {
            Self::Systemd | Self::TaskScheduler => &[],
            Self::Launchd => &["XDG_RUNTIME_DIR", "TMPDIR"],
        }
    }
}

/// What a generated service runs: the binary and its environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    pub binary: String,
    pub env: Vec<(String, String)>,
}

/// The environment written into the service: [`IDLE_SHUTDOWN_ENV`], then each
/// carried variable `lookup` finds set and non-empty, in a fixed order.
///
/// [`CARRIED_ENV`] and manager-specific path values must be absolute: a
/// relative one would resolve against the service's working directory, not
/// the shell's, and so name a different socket. [`CARRIED_SCALAR_ENV`] values
/// are carried as written, without path validation. The renderers reject
/// control characters and escape values for their service format.
pub fn carried_env(
    manager: ServiceManager,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Vec<(String, String)>, String> {
    let mut env = vec![(
        IDLE_SHUTDOWN_ENV.0.to_string(),
        IDLE_SHUTDOWN_ENV.1.to_string(),
    )];
    for name in CARRIED_ENV.iter().chain(manager.extra_carried_env()) {
        let Some(value) = lookup(name).filter(|v| !v.is_empty()) else {
            continue;
        };
        if !Path::new(&value).is_absolute() {
            return Err(format!(
                "{name} is set to `{value}`, which is not an absolute path; the service \
                 would resolve it from a different directory than this shell does"
            ));
        }
        env.push((name.to_string(), value));
    }
    for name in CARRIED_SCALAR_ENV {
        if let Some(value) = lookup(name).filter(|v| !v.is_empty()) {
            env.push((name.to_string(), value));
        }
    }
    Ok(env)
}

/// Refuse a value no service file can hold on one line.
fn reject_control_chars(what: &str, value: &str) -> Result<(), String> {
    if value.contains(|c: char| c.is_control()) {
        return Err(format!("{what} contains a control character: {value:?}"));
    }
    Ok(())
}

/// A string inside double quotes in a systemd unit: `%` is a specifier and
/// `\` and `"` are quoting, so all three are escaped.
fn systemd_quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '%' => out.push_str("%%"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The systemd user unit for `spec`.
///
/// `ExecStart` also expands `$`, so the binary's path escapes it as `$$`.
/// `WorkingDirectory=~` starts the daemon in the home directory, as a daemon
/// lazy-spawned from a shell there would be: project configuration is found
/// by walking up from the daemon's directory, which from `/` would miss
/// `~/.dot-agent-deck.toml`. `RestartSec` spaces out a crash loop, which at
/// systemd's 100 ms default would reach its start limit within a second.
/// `Delegate=yes` hands the daemon its unit's cgroup subtree, where it starts
/// each agent in a cgroup of its own (issue #1897, [`crate::run_cgroup`]);
/// stopping the unit still kills everything in it, those cgroups included.
///
/// `OOMPolicy=continue` (issue #2665): every agent, and every build or test
/// an agent runs, is a process of this unit, and systemd's default for a
/// service, `OOMPolicy=stop`, stops the whole unit when the kernel OOM-kills
/// any one of them, so one build out of memory took the daemon and every
/// agent down with it. With `continue` only the process the kernel chose
/// dies. systemd 259 already defaults a `Delegate=yes` unit to `continue`;
/// the line is written anyway, so the unit does not depend on a default
/// whose version the systemd changelog does not record, and so a reader of
/// the file sees the policy. It also governs what the unit does after
/// systemd-oomd kills a cgroup in it, and oomd picks only leaf cgroups (or
/// ones with `memory.oom.group=1`, which `continue` does not set), so where
/// the daemon has made the run cgroups below it picks one leaf — an agent's
/// run, or the daemon's own leaf — rather than the unit as a whole.
///
/// `TimeoutStopSec=10` (issue #2861): after an upgrade's exit systemd starts
/// the new build only once the unit's cgroup is empty, and one process that
/// ignores SIGTERM holds that for this long, 90 s by default. The daemon gives
/// its agents [`crate::agent_pty::AGENT_TERMINATE_GRACE`] and then flushes its
/// own files, which fits; and with `RestartSec` it ends inside the
/// [`crate::daemon_upgrade::VERIFY_TIMEOUT`] an upgrade waits.
pub fn render_systemd_unit(spec: &ServiceSpec) -> Result<String, String> {
    reject_control_chars("the binary path", &spec.binary)?;
    let mut unit = String::from(
        "# Written by `dot-agent-deck daemon install`; `daemon uninstall` removes it.\n\
         # Put local changes in a drop-in (`systemctl --user edit dot-agent-deck.service`):\n\
         # a reinstall rewrites this file.\n\
         [Unit]\n\
         Description=dot-agent-deck daemon\n",
    );
    unit.push_str(&format!(
        "Documentation={DOCS_URL}\n\n[Service]\nWorkingDirectory=~\n"
    ));
    unit.push_str(&format!(
        "ExecStart={} daemon serve\n",
        systemd_quoted(&spec.binary).replace('$', "$$")
    ));
    for (name, value) in &spec.env {
        reject_control_chars(name, value)?;
        unit.push_str(&format!(
            "Environment={}\n",
            systemd_quoted(&format!("{name}={value}"))
        ));
    }
    unit.push_str(
        "Delegate=yes\n\
         OOMPolicy=continue\n\
         Restart=on-failure\n\
         RestartSec=2\n\
         TimeoutStopSec=10\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
    );
    Ok(unit)
}

fn xml_escaped(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The LaunchAgent plist for `spec`, run from `home` (see
/// [`render_systemd_unit`] for why) and logging to [`launchd_log_path`].
///
/// `KeepAlive` is `{SuccessfulExit: false}`, launchd's spelling of systemd's
/// `Restart=on-failure`: a plain `KeepAlive true` would start the daemon again
/// after `daemon stop`.
pub fn render_launchd_plist(spec: &ServiceSpec, home: &Path) -> Result<String, String> {
    reject_control_chars("the binary path", &spec.binary)?;
    let log = launchd_log_path(home);
    let log = log.to_string_lossy();
    let home = home.to_string_lossy();
    reject_control_chars("the home directory", &home)?;
    let mut env = String::new();
    for (name, value) in &spec.env {
        reject_control_chars(name, value)?;
        env.push_str(&format!(
            "    <key>{}</key>\n    <string>{}</string>\n",
            xml_escaped(name),
            xml_escaped(value)
        ));
    }
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by `dot-agent-deck daemon install`; `daemon uninstall` removes it. A reinstall rewrites this file. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{binary}</string>
    <string>daemon</string>
    <string>serve</string>
  </array>
  <key>WorkingDirectory</key>
  <string>{home}</string>
  <key>EnvironmentVariables</key>
  <dict>
{env}  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        label = LAUNCHD_LABEL,
        binary = xml_escaped(&spec.binary),
        home = xml_escaped(&home),
        log = xml_escaped(&log),
    ))
}

/// Where the LaunchAgent's output goes.
pub fn launchd_log_path(home: &Path) -> PathBuf {
    home.join("Library").join("Logs").join("dot-agent-deck.log")
}

/// The Task Scheduler task's name, before the user it belongs to: the task
/// library's root folder is shared by every account on the machine, so
/// [`task_name`] appends the user's SID.
pub const TASK_NAME_PREFIX: &str = "dot-agent-deck-daemon";

/// The file the rendered task XML is kept in ([`ServiceManager::service_file`]).
pub const TASK_XML_FILE: &str = "daemon-task.xml";

/// The task's name for the account with this `sid`: [`TASK_NAME_PREFIX`], a
/// dash and the SID. The account's name is no substitute: a local and a domain
/// account may share one, and a rename changes it, which would leave the
/// installed task behind under the old name. A SID holds only letters, digits
/// and dashes, so the name needs no quoting where a person types it.
pub fn task_name(sid: &str) -> String {
    format!("{TASK_NAME_PREFIX}-{sid}")
}

/// Refuse a value Task Scheduler would rewrite: it expands `%NAME%` in an
/// action's command, arguments and working directory, and has no escape for
/// a literal `%`.
fn reject_percent(what: &str, value: &str) -> Result<(), String> {
    if value.contains('%') {
        return Err(format!(
            "{what} contains `%`, which Task Scheduler would read as an environment \
             variable: {value}"
        ));
    }
    Ok(())
}

/// One argument quoted for a Windows command line as `CommandLineToArgvW`
/// and the C runtime split it: left alone when it has no space, tab or `"`,
/// otherwise wrapped in `"`, with each `"` escaped as `\"` and the
/// backslashes before a `"` (or the closing one) doubled.
pub fn windows_quoted_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// The task action's argument string: `daemon supervise`, then
/// `--env NAME=VALUE` for each variable in `env`, in order.
pub fn task_arguments(env: &[(String, String)]) -> Result<String, String> {
    let mut args = String::from("daemon supervise");
    for (name, value) in env {
        reject_control_chars(name, value)?;
        let assignment = format!("{name}={value}");
        reject_percent(name, &assignment)?;
        args.push_str(" --env ");
        args.push_str(&windows_quoted_arg(&assignment));
    }
    Ok(args)
}

/// The Task Scheduler task for `spec`, as the XML `schtasks /Create /XML`
/// reads: started at `user_id`'s logon (a SID, or `DOMAIN\user`), running as
/// that user with a limited token (`LeastPrivilege`) and only while they are
/// logged on (`InteractiveToken`, so no password is stored and no
/// administrator rights are needed), from `home` (see
/// [`render_systemd_unit`] for why).
///
/// The settings are the ones a daemon needs that Task Scheduler's defaults
/// get wrong: no execution time limit (`PT0S`; the default stops a task
/// after three days), not kept from starting or stopped on battery, not
/// stopped when the machine leaves idle, normal priority (the default, 7, is
/// below normal, and every agent would inherit it), and `IgnoreNew`, so
/// running the task while it runs starts nothing.
pub fn render_task_xml(spec: &ServiceSpec, user_id: &str, home: &Path) -> Result<String, String> {
    reject_control_chars("the binary path", &spec.binary)?;
    reject_percent("the binary path", &spec.binary)?;
    if spec.binary.contains('"') {
        return Err(format!(
            "the binary path contains a double quote: {}",
            spec.binary
        ));
    }
    reject_control_chars("the user", user_id)?;
    let home = home.to_string_lossy();
    reject_control_chars("the home directory", &home)?;
    reject_percent("the home directory", &home)?;
    let command = if spec.binary.contains([' ', '\t']) {
        format!("\"{}\"", spec.binary)
    } else {
        spec.binary.clone()
    };
    let arguments = task_arguments(&spec.env)?;
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<!-- Written by `dot-agent-deck daemon install`; `daemon uninstall` removes the task. A reinstall rewrites it. -->
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>DOT Deck (dot-agent-deck) daemon: starts the daemon for AI coding agents when you log in. {docs}</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{arguments}</Arguments>
      <WorkingDirectory>{home}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#,
        docs = DOCS_URL,
        user = xml_escaped(user_id),
        command = xml_escaped(&command),
        arguments = xml_escaped(&arguments),
        home = xml_escaped(&home),
    ))
}

/// `xml` as `schtasks /Create /XML` reads it most reliably: UTF-16
/// little-endian with a byte-order mark, matching the declaration
/// [`render_task_xml`] writes.
pub fn utf16le_with_bom(xml: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// `schtasks` arguments registering (or replacing) task `name` from `xml`.
pub fn schtasks_create(xml: &Path, name: &str) -> Vec<String> {
    vec![
        "/Create".into(),
        "/XML".into(),
        xml.to_string_lossy().into_owned(),
        "/TN".into(),
        name.into(),
        "/F".into(),
    ]
}

/// `schtasks` arguments starting task `name` now.
pub fn schtasks_run(name: &str) -> Vec<String> {
    vec!["/Run".into(), "/TN".into(), name.into()]
}

/// `schtasks` arguments that succeed exactly when task `name` is registered.
pub fn schtasks_query(name: &str) -> Vec<String> {
    vec!["/Query".into(), "/TN".into(), name.into()]
}

/// `schtasks` arguments deleting task `name` without asking.
pub fn schtasks_delete(name: &str) -> Vec<String> {
    vec!["/Delete".into(), "/TN".into(), name.into(), "/F".into()]
}

/// The `schtasks` invocations `install` makes for `plan`, in order.
/// Registering is the "enable" of the Unix managers; `/Run` is the start,
/// made only when nothing is running. `/Create /F` replaces the definition
/// and leaves a running instance running.
pub fn task_install_steps(plan: InstallPlan, xml: &Path, name: &str) -> Vec<Vec<String>> {
    let mut steps = vec![schtasks_create(xml, name)];
    if plan == InstallPlan::EnableAndStart {
        steps.push(schtasks_run(name));
    }
    steps
}

/// The `schtasks` invocations `uninstall` makes: delete the task when it is
/// registered, nothing otherwise. Never `/End`, which terminates the running
/// `daemon supervise` and, with it, the guarantee that the daemon it started
/// is restarted until `daemon stop`: like the Unix paths, uninstall leaves a
/// running daemon running.
pub fn task_uninstall_steps(registered: bool, name: &str) -> Vec<Vec<String>> {
    if registered {
        vec![schtasks_delete(name)]
    } else {
        Vec::new()
    }
}

/// What `install` found before deciding what to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallObservation {
    /// The service manager has the daemon running (systemd: the unit is
    /// active; launchd: the job has a process).
    pub service_running: bool,
    /// Something holds this shell's endpoint ([`endpoint_occupied`]).
    pub daemon_live: bool,
}

/// What `install` does after writing the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPlan {
    /// Nothing is running: enable the service and start it now.
    EnableAndStart,
    /// The service is already running: enable it and leave it running. The
    /// new file takes effect when it next starts.
    EnableKeepRunning,
    /// A daemon the service manager did not start holds the endpoint: enable
    /// the service for the next login without starting it, since a second
    /// daemon could not bind and would only fail and be retried.
    EnableOnly,
}

pub fn plan_install(observed: InstallObservation) -> InstallPlan {
    match (observed.service_running, observed.daemon_live) {
        (true, _) => InstallPlan::EnableKeepRunning,
        (false, true) => InstallPlan::EnableOnly,
        (false, false) => InstallPlan::EnableAndStart,
    }
}

/// How `install` starts a launchd job that has no process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchdStart {
    /// Not loaded: `bootstrap` loads the plist just written and starts it.
    Bootstrap,
    /// Loaded: `bootout`, then `bootstrap`. launchd runs the definition it
    /// loaded, not the file, so a `kickstart` would start whatever plist was
    /// loaded last: with changed socket overrides the daemon binds where this
    /// shell no longer looks (issue #1176, measured on GitHub's macOS
    /// runners). Whether this run changed the file does not tell whether the
    /// loaded definition matches it, since an install while the service runs
    /// writes the file and leaves the old definition loaded. The job has no
    /// process, so unloading it stops nothing.
    Reload,
}

pub fn launchd_start(loaded: bool) -> LaunchdStart {
    if loaded {
        LaunchdStart::Reload
    } else {
        LaunchdStart::Bootstrap
    }
}

/// What `uninstall` does with the launchd job. (systemd needs no decision:
/// `disable` without `--now` never stops the unit.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UninstallPlan {
    /// Unload the job: it has no process, so unloading stops nothing.
    Unload,
    /// Leave the job loaded, because unloading a launchd job stops its
    /// daemon. It is gone at the next login, and `daemon stop` ends it for
    /// good before then.
    LeaveLoaded,
    /// Nothing is loaded.
    NothingLoaded,
}

/// Decided from launchd's own record of the job rather than from a probe at
/// this shell's endpoint: a shell with different socket settings would find
/// nothing there while the job's daemon runs.
pub fn plan_uninstall(job_loaded: bool, job_running: bool) -> UninstallPlan {
    match (job_loaded, job_running) {
        (false, _) => UninstallPlan::NothingLoaded,
        (true, true) => UninstallPlan::LeaveLoaded,
        (true, false) => UninstallPlan::Unload,
    }
}

/// The process id `launchctl print gui/<uid>/<label>` reports for a loaded
/// job, if it has one: a `pid = <n>` line. A loaded job whose daemon exited
/// cleanly stays loaded with no such line.
pub fn launchd_job_pid(print_stdout: &str) -> Option<u32> {
    print_stdout.lines().find_map(|line| {
        line.trim()
            .strip_prefix("pid = ")
            .and_then(|pid| pid.trim().parse().ok())
    })
}

/// Write `content` to `path`, creating its directory, through a temporary
/// file renamed into place so a reader never sees half a unit. The temporary
/// name carries this process's id, so two installs at once cannot write into
/// each other's. Returns whether the file changed.
pub fn write_service_file(path: &Path, content: &str) -> std::io::Result<bool> {
    if std::fs::read_to_string(path).is_ok_and(|existing| existing == content) {
        return Ok(false);
    }
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("service file has no parent directory"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp.{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(true)
}

/// Make `path` a file only its owner can read before something else opens it
/// for appending: launchd creates a LaunchAgent's log with the default umask,
/// and the daemon's output carries hook payloads and task text. An existing
/// file is narrowed to the same mode.
pub fn ensure_private_file(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        options.mode(0o600);
        options.open(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    options.open(path)?;
    Ok(())
}

/// Whether `loginctl show-user <uid> -p Linger --value` output means
/// lingering is off. Anything unrecognised is not reported, so a host without
/// logind prints no advice that does not apply to it.
pub fn linger_is_off(loginctl_stdout: &str) -> bool {
    loginctl_stdout.trim() == "no"
}

/// Whether systemd loads the unit from `written`, given the `FragmentPath`
/// it reports. A different path means systemd reads another copy (an older
/// unit earlier in its search path), or does not search the directory this
/// shell's `XDG_CONFIG_HOME` named at all.
pub fn systemd_loads(fragment_path: &str, written: &Path) -> bool {
    let fragment = Path::new(fragment_path.trim());
    if fragment.as_os_str().is_empty() {
        return false;
    }
    fragment == written
        || matches!(
            (std::fs::canonicalize(fragment), std::fs::canonicalize(written)),
            (Ok(a), Ok(b)) if a == b
        )
}

// `install` and `uninstall` are one-shot CLI processes: the runtime they run
// on exists for the endpoint probe and runs nothing else, so the blocking
// calls below hold up no other work.

/// Run a service-manager tool, naming it when it cannot be started at all.
fn run_tool(program: &str, args: &[&str]) -> Result<std::process::Output, String> {
    use crate::platform::helper::HelperCommand as _;
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .as_helper()
        .output()
        .map_err(|e| format!("could not run `{program}`: {e}"))
}

/// [`run_tool`], requiring success; the error carries the tool's stderr.
fn run_tool_ok(program: &str, args: &[&str]) -> Result<std::process::Output, String> {
    let output = run_tool(program, args)?;
    if output.status.success() {
        return Ok(output);
    }
    Err(format!(
        "`{program} {}` failed ({}): {}",
        args.join(" "),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

/// One bounded `Hello` probe at this shell's attach endpoint.
async fn probe_endpoint() -> Result<
    Result<Option<crate::daemon_protocol::AttachResponse>, crate::daemon_client::ClientError>,
    tokio::time::error::Elapsed,
> {
    let client = crate::daemon_client::DaemonClient::new(
        crate::endpoint_resolve::client_attach_socket_path(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(3), client.probe_running()).await
}

/// Whether something holds this shell's endpoint. Anything other than a clean
/// "nothing is listening" counts: a service started beside it could not bind.
async fn endpoint_occupied() -> bool {
    !matches!(probe_endpoint().await, Ok(Ok(None)))
}

/// Poll until a daemon completes a `Hello` at this shell's endpoint, for as
/// long as a lazy-spawned daemon is given to bind. Unlike
/// [`endpoint_occupied`], only a real reply counts.
async fn wait_for_daemon() -> bool {
    let deadline = tokio::time::Instant::now() + crate::daemon_attach::daemon_start_poll_timeout();
    loop {
        if matches!(probe_endpoint().await, Ok(Ok(Some(_)))) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

fn unsupported() -> String {
    "`daemon install` supports systemd (Linux), launchd (macOS) and Task Scheduler \
     (Windows) only"
        .to_string()
}

/// This user's uid, as the service-manager commands spell it. Unix only: the
/// Task Scheduler path names the user by SID ([`windows_user`]).
fn uid() -> String {
    #[cfg(unix)]
    {
        crate::platform::paths::current_uid().to_string()
    }
    #[cfg(not(unix))]
    {
        String::new()
    }
}

fn launchd_domain() -> String {
    format!("gui/{}", uid())
}

fn launchd_target() -> String {
    format!("{}/{LAUNCHD_LABEL}", launchd_domain())
}

/// `launchctl print` of the job: `None` when it is not loaded, else its pid
/// if it has a process.
fn launchd_job(target: &str) -> Result<Option<Option<u32>>, String> {
    let output = run_tool("launchctl", &["print", target])?;
    Ok(output
        .status
        .success()
        .then(|| launchd_job_pid(&String::from_utf8_lossy(&output.stdout))))
}

/// `bootout` can return before launchd has finished removing the job, and a
/// `bootstrap` in that window fails. Wait a few seconds at most for
/// `launchctl print` to stop finding it; a job still there afterwards is left
/// to the `bootstrap` to report.
async fn wait_until_unloaded(target: &str) {
    for _ in 0..20 {
        if matches!(launchd_job(target), Ok(None)) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// The unit file systemd reports loading `SYSTEMD_UNIT` from, or empty.
fn systemd_fragment_path() -> Result<String, String> {
    let output = run_tool(
        "systemctl",
        &[
            "--user",
            "show",
            "-p",
            "FragmentPath",
            "--value",
            SYSTEMD_UNIT,
        ],
    )?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// `dot-agent-deck daemon install`. Prints what it did on stdout; an `Err`
/// is the message the caller prints before exiting non-zero.
pub async fn run_install() -> Result<(), String> {
    let manager = ServiceManager::for_this_platform().ok_or_else(unsupported)?;
    let binary = crate::platform::paths::durable_binary_path_for(
        crate::platform::paths::PinPurpose::Service,
    )
    .map_err(|e| format!("could not find an installed dot-agent-deck to run: {e}"))?;
    let binary = match manager {
        ServiceManager::TaskScheduler => logon_task_program(&binary),
        ServiceManager::Systemd | ServiceManager::Launchd => binary,
    };
    let home = crate::platform::paths::home_dir();
    let spec = ServiceSpec {
        binary,
        env: carried_env(manager, |name| std::env::var(name).ok())?,
    };
    let file = manager.service_file(&home, crate::platform::paths::xdg_config_home().as_deref());
    let content = match manager {
        ServiceManager::Systemd => render_systemd_unit(&spec)?,
        ServiceManager::Launchd => render_launchd_plist(&spec, &home)?,
        ServiceManager::TaskScheduler => {
            let sid = windows_user()?;
            let xml = render_task_xml(&spec, &sid, &home)?;
            refuse_replaceable_binary(&spec.binary, untrusted_binary_writer)?;
            return install_task_scheduler(&file, &xml, &task_name(&sid), &spec.binary).await;
        }
    };
    let changed = write_service_file(&file, &content)
        .map_err(|e| format!("could not write {}: {e}", file.display()))?;
    println!(
        "{} {} (runs {} daemon serve)",
        if changed { "wrote" } else { "unchanged:" },
        file.display(),
        spec.binary
    );

    match manager {
        ServiceManager::Systemd => install_systemd(&file, changed).await?,
        ServiceManager::Launchd => install_launchd(&file, changed).await?,
        ServiceManager::TaskScheduler => unreachable!("returned above"),
    }
    Ok(())
}

/// The SID of the user the task runs as, which also names it ([`task_name`]).
fn windows_user() -> Result<String, String> {
    #[cfg(windows)]
    {
        crate::platform::paths::current_user_sid()
            .map_err(|e| format!("could not read this user's SID: {e}"))
    }
    #[cfg(not(windows))]
    {
        Err(unsupported())
    }
}

/// [`run_tool`] for Windows' own `schtasks.exe`, with an argv from the pure
/// step builders.
fn schtasks(args: &[String]) -> Result<std::process::Output, String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_tool(&schtasks_program()?, &args)
}

fn schtasks_ok(args: &[String]) -> Result<std::process::Output, String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_tool_ok(&schtasks_program()?, &args)
}

/// `schtasks.exe` by its full path. Started by name, it would be looked for in
/// the deck's own folder first, where any file of that name would run instead.
fn schtasks_program() -> Result<String, String> {
    #[cfg(windows)]
    {
        crate::platform::exe_lookup::system_program("schtasks.exe")
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|e| format!("could not find the Windows system folder: {e}"))
    }
    #[cfg(not(windows))]
    {
        Err(unsupported())
    }
}

/// Why the registered task `name` is not only this user's to change, or `None`
/// when it is, or when there is no such task.
fn foreign_task(name: &str) -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        crate::platform::task_scheduler::security_descriptor(name)
            .and_then(|sddl| match sddl {
                Some(sddl) => crate::platform::fsperm::task_descriptor_untrusted_writer(&sddl),
                None => Ok(None),
            })
            .map_err(|e| {
                format!(
                    "could not read who owns task {name}: {e}. It may belong to another \
                     account. {}",
                    task_removal_advice(name)
                )
            })
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        Ok(None)
    }
}

/// The program the registered task `name` starts, or `None` when there is no
/// such task.
fn registered_task_program(name: &str) -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        crate::platform::task_scheduler::definition(name)
            .map_err(|e| format!("could not read task {name}: {e}"))?
            .map(|xml| {
                task_xml_program(&xml).ok_or_else(|| format!("task {name} names no program"))
            })
            .transpose()
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        Ok(None)
    }
}

/// The `<Command>` of a task definition [`render_task_xml`] rendered, as the text
/// it was rendered from, without the quotes a path with spaces gets.
#[cfg(any(windows, test))]
fn task_xml_program(xml: &str) -> Option<String> {
    let (_, rest) = xml.split_once("<Command>")?;
    let (command, _) = rest.split_once("</Command>")?;
    let command = command
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    Some(command.trim().trim_matches('"').to_string())
}

/// Whether the task's `program` is the file `this`. Windows ignores case, and one
/// that is gone is compared by its name.
fn is_same_program(program: &str, this: &Path) -> bool {
    let spelled = |path: &Path| {
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        crate::platform::paths::without_verbatim_prefix(&path.to_string_lossy()).to_lowercase()
    };
    spelled(Path::new(program)) == spelled(this)
}

/// What to do about a task this command will not touch.
fn task_removal_advice(name: &str) -> String {
    format!(
        "Ask that account's user or an administrator to delete it with \
         `schtasks /Delete /TN {name} /F`, then run this command again"
    )
}

/// Refuse to update or delete the task `name` when someone else could edit it.
///
/// Replacing a task's definition leaves its owner and permissions as they
/// were (`service_012` measures it), so the account that registered it first
/// would keep full rights over the task that starts this user's daemon. In that
/// test it could not register a definition that runs as this user again; the
/// check does not rest on that holding for every route.
fn refuse_foreign_task(name: &str) -> Result<(), String> {
    match foreign_task(name)? {
        None => Ok(()),
        Some(reason) => Err(format!(
            "task {name} is already registered, and {reason}, so it was left alone. {}",
            task_removal_advice(name)
        )),
    }
}

/// The program the logon task runs for an installed `binary`: the one behind
/// Scoop's shim, when `binary` is one
/// ([`crate::platform::paths::behind_scoop_shim`]). What the task really runs
/// is what [`refuse_replaceable_binary`] judges.
fn logon_task_program(binary: &str) -> String {
    crate::platform::paths::behind_scoop_shim(Path::new(binary))
        .to_string_lossy()
        .into_owned()
}

/// Refuse to have Windows run `binary` at every logon when another account
/// could replace it: its file, a folder on the way to it, or, for a Scoop
/// shim, the file naming the program it starts and that program
/// ([`crate::platform::paths::untrusted_program_writer`], the judge the agent
/// hook installers' pin goes through too).
fn refuse_replaceable_binary(
    binary: &str,
    untrusted: impl Fn(&Path) -> Option<String>,
) -> Result<(), String> {
    let binary = Path::new(binary);
    match crate::platform::paths::untrusted_program_writer(binary, untrusted) {
        None => Ok(()),
        Some(reason) => Err(format!(
            "the logon task would run {}, which someone besides you and this computer's \
             administrators could replace: {reason}. Nothing was installed. Install \
             dot-agent-deck on a local disk, where only you and administrators can change \
             files, such as a folder in your user profile, and run `daemon install` from \
             that copy",
            binary.display()
        )),
    }
}

/// [`refuse_replaceable_binary`]'s judge on this machine. Only the Windows task
/// asks it here, after `durable_binary_path` has already passed over or refused
/// such a path on every platform (on Windows since PRD #164); the logon task
/// asks again so its refusal speaks of the task, not of agent hooks.
fn untrusted_binary_writer(path: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        crate::platform::fsperm::untrusted_path_writer(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Whether the daemon answering at this shell's endpoint says a supervisor
/// started it. On Windows that is the task's `daemon supervise`: read from
/// the daemon rather than from `schtasks /Query`, whose status column is
/// translated into the system's language.
async fn supervised_daemon_live() -> bool {
    matches!(probe_endpoint().await, Ok(Ok(Some(hello))) if hello.supervised)
}

async fn install_task_scheduler(
    file: &Path,
    xml: &str,
    name: &str,
    binary: &str,
) -> Result<(), String> {
    refuse_foreign_task(name)?;
    let bytes = utf16le_with_bom(xml);
    let changed = std::fs::read(file).map_or(true, |existing| existing != bytes);
    if changed {
        let dir = file
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", file.display()))?;
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        std::fs::write(file, &bytes)
            .map_err(|e| format!("could not write {}: {e}", file.display()))?;
    }
    let service_running = supervised_daemon_live().await;
    let daemon_live = service_running || endpoint_occupied().await;
    let plan = plan_install(InstallObservation {
        service_running,
        daemon_live,
    });
    let steps = task_install_steps(plan, file, name);
    schtasks_ok(&steps[0])?;
    // Again, now that it is registered: someone could have registered one of
    // this name since the check above.
    if let Err(refusal) = refuse_foreign_task(name) {
        let _ = schtasks(&schtasks_delete(name));
        return Err(refusal);
    }
    println!(
        "registered task {name} from {} (runs {binary} daemon supervise at logon)",
        file.display()
    );
    match plan {
        InstallPlan::EnableAndStart => {
            for step in &steps[1..] {
                schtasks_ok(step)?;
            }
            if !wait_for_daemon().await {
                return Err(format!(
                    "task {name} was started, but no daemon answered at {} in time. The task \
                     runs only while this user is signed in to Windows on its desktop, and an \
                     ssh session does not count: if the user is not, sign in there once and the \
                     daemon starts by itself. Otherwise check \
                     `schtasks /Query /TN {name} /V /FO LIST` and daemon.log in the state \
                     directory (%LOCALAPPDATA%\\dot-agent-deck unless \
                     DOT_AGENT_DECK_STATE_DIR is set)",
                    crate::endpoint_resolve::client_attach_socket_path().display()
                ));
            }
            println!("the daemon is running as task {name}");
        }
        InstallPlan::EnableKeepRunning => {
            if changed {
                println!(
                    "task {name} is already running and was left running; the new definition \
                     applies from its next start"
                );
            } else {
                println!("task {name} is already running");
            }
        }
        InstallPlan::EnableOnly => {
            println!(
                "a daemon not started by the task is running, so task {name} was registered \
                 but not started; it starts at your next logon. To switch now: \
                 `dot-agent-deck daemon stop`, then `schtasks /Run /TN {name}`"
            );
        }
    }
    Ok(())
}

async fn install_systemd(file: &Path, changed: bool) -> Result<(), String> {
    run_tool_ok("systemctl", &["--user", "daemon-reload"])?;
    let fragment = systemd_fragment_path()?;
    if !systemd_loads(&fragment, file) {
        return Err(format!(
            "wrote {}, but systemd loads {SYSTEMD_UNIT} from {}. Remove that copy, or, \
             if this shell's XDG_CONFIG_HOME differs from the systemd user manager's, run \
             `daemon install` with the same value the manager has",
            file.display(),
            if fragment.is_empty() {
                "nowhere: it does not read that directory"
            } else {
                &fragment
            }
        ));
    }
    let service_running = run_tool(
        "systemctl",
        &["--user", "is-active", "--quiet", SYSTEMD_UNIT],
    )?
    .status
    .success();
    let daemon_live = endpoint_occupied().await;
    match plan_install(InstallObservation {
        service_running,
        daemon_live,
    }) {
        InstallPlan::EnableAndStart => {
            run_tool_ok("systemctl", &["--user", "enable", "--now", SYSTEMD_UNIT])?;
            if !wait_for_daemon().await {
                return Err(format!(
                    "{SYSTEMD_UNIT} started, but no daemon answered at {} in time. \
                     Check `systemctl --user status {SYSTEMD_UNIT}` and \
                     `journalctl --user -u {SYSTEMD_UNIT}`; if the service is running, \
                     this shell looks for the daemon somewhere else (compare \
                     `echo $XDG_RUNTIME_DIR` here and in the service)",
                    crate::endpoint_resolve::client_attach_socket_path().display()
                ));
            }
            println!("the daemon is running as {SYSTEMD_UNIT}");
        }
        InstallPlan::EnableKeepRunning => {
            run_tool_ok("systemctl", &["--user", "enable", SYSTEMD_UNIT])?;
            if changed {
                println!(
                    "{SYSTEMD_UNIT} is already running and was left running; its OOMPolicy \
                     applies now, and the rest of the new unit from its next start \
                     (`systemctl --user restart {SYSTEMD_UNIT}` applies it now and stops its \
                     agents)"
                );
            } else {
                println!("{SYSTEMD_UNIT} is already running");
            }
        }
        InstallPlan::EnableOnly => {
            run_tool_ok("systemctl", &["--user", "enable", SYSTEMD_UNIT])?;
            println!(
                "a daemon not started by systemd is running, so {SYSTEMD_UNIT} was enabled \
                 but not started; it starts at your next login. To switch now: \
                 `dot-agent-deck daemon stop`, then `systemctl --user start {SYSTEMD_UNIT}`"
            );
        }
    }
    let uid = uid();
    if let Ok(output) = run_tool("loginctl", &["show-user", &uid, "-p", "Linger", "--value"])
        && output.status.success()
        && linger_is_off(&String::from_utf8_lossy(&output.stdout))
    {
        println!(
            "lingering is off, so the service starts when you log in, not at boot. \
             To start it at boot: sudo loginctl enable-linger \"$USER\""
        );
    }
    Ok(())
}

async fn install_launchd(file: &Path, changed: bool) -> Result<(), String> {
    let log = launchd_log_path(&crate::platform::paths::home_dir());
    ensure_private_file(&log).map_err(|e| format!("could not prepare {}: {e}", log.display()))?;
    let file = file.to_string_lossy();
    let target = launchd_target();
    let job = launchd_job(&target)?;
    let loaded = job.is_some();
    let daemon_live = endpoint_occupied().await;
    match plan_install(InstallObservation {
        service_running: job.flatten().is_some(),
        daemon_live,
    }) {
        InstallPlan::EnableAndStart => {
            // A loaded job whose daemon was stopped stays loaded, and
            // `bootstrap` refuses a loaded job; see [`LaunchdStart`].
            match launchd_start(loaded) {
                LaunchdStart::Bootstrap => {
                    run_tool_ok("launchctl", &["bootstrap", &launchd_domain(), &file])?;
                }
                LaunchdStart::Reload => {
                    run_tool_ok("launchctl", &["bootout", &target])?;
                    wait_until_unloaded(&target).await;
                    run_tool_ok("launchctl", &["bootstrap", &launchd_domain(), &file])?;
                }
            }
            if !wait_for_daemon().await {
                return Err(format!(
                    "the LaunchAgent was started, but no daemon answered at {} in time. \
                     Check `launchctl print {target}` and ~/Library/Logs/dot-agent-deck.log",
                    crate::endpoint_resolve::client_attach_socket_path().display()
                ));
            }
            println!("the daemon is running as LaunchAgent {LAUNCHD_LABEL}");
        }
        InstallPlan::EnableKeepRunning => {
            if changed {
                println!(
                    "LaunchAgent {LAUNCHD_LABEL} is already running and was left running; \
                     the new plist applies from your next login"
                );
            } else {
                println!("LaunchAgent {LAUNCHD_LABEL} is already running");
            }
        }
        InstallPlan::EnableOnly => {
            let start = match launchd_start(loaded) {
                LaunchdStart::Bootstrap => {
                    format!("launchctl bootstrap {} {file}", launchd_domain())
                }
                LaunchdStart::Reload => format!(
                    "launchctl bootout {target}`, then `launchctl bootstrap {} {file}",
                    launchd_domain()
                ),
            };
            println!(
                "a daemon not started by launchd is running, so the LaunchAgent was not \
                 started; it starts at your next login. To switch now: \
                 `dot-agent-deck daemon stop`, then `{start}`"
            );
        }
    }
    Ok(())
}

/// `dot-agent-deck daemon uninstall`. Removes the service so it no longer
/// starts, and leaves a running daemon running.
///
/// With `only_this_program`, which the Windows app's uninstaller asks for
/// (`desktop/src-tauri/windows/installer-hooks.nsh`), a logon task that runs
/// another copy than the one answering this is left alone. Only Windows can
/// say so yet, and elsewhere it is refused.
pub async fn run_uninstall(only_this_program: bool) -> Result<(), String> {
    let manager = ServiceManager::for_this_platform().ok_or_else(unsupported)?;
    if only_this_program {
        if manager != ServiceManager::TaskScheduler {
            return Err("--only-this-program is for the Windows logon task".into());
        }
        let name = task_name(&windows_user()?);
        let program = registered_task_program(&name)?;
        let this = std::env::current_exe().map_err(|e| format!("could not find myself: {e}"))?;
        match program {
            Some(program) if is_same_program(&program, &this) => {}
            Some(program) => {
                println!("left alone: task {name} runs {program}");
                return Ok(());
            }
            None => {
                println!("not installed: no task {name}");
                return Ok(());
            }
        }
    }
    let home = crate::platform::paths::home_dir();
    let file = manager.service_file(&home, crate::platform::paths::xdg_config_home().as_deref());
    let still_running = match manager {
        ServiceManager::TaskScheduler => {
            let name = task_name(&windows_user()?);
            refuse_foreign_task(&name)?;
            let registered = schtasks(&schtasks_query(&name))?.status.success();
            let steps = task_uninstall_steps(registered, &name);
            for step in &steps {
                schtasks_ok(step)?;
            }
            if registered {
                println!("removed task {name}");
            } else {
                println!("not installed: no task {name}");
            }
            // The XML kept for reading goes with the task.
            match std::fs::remove_file(&file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("could not remove {}: {e}", file.display())),
            }
            supervised_daemon_live().await
        }
        ServiceManager::Systemd => {
            let fragment = systemd_fragment_path()?;
            if !fragment.is_empty() && !systemd_loads(&fragment, &file) {
                println!(
                    "note: systemd loads {SYSTEMD_UNIT} from {fragment}, which this command \
                     does not remove"
                );
            }
            // `disable` without `--now` never stops the unit. A unit that was
            // never installed fails here, which is not an error to report.
            let _ = run_tool("systemctl", &["--user", "disable", SYSTEMD_UNIT])?;
            remove_service_file(&file)?;
            run_tool_ok("systemctl", &["--user", "daemon-reload"])?;
            run_tool(
                "systemctl",
                &["--user", "is-active", "--quiet", SYSTEMD_UNIT],
            )?
            .status
            .success()
        }
        ServiceManager::Launchd => {
            let target = launchd_target();
            let job = launchd_job(&target)?;
            let plan = plan_uninstall(job.is_some(), job.flatten().is_some());
            if plan == UninstallPlan::Unload {
                run_tool_ok("launchctl", &["bootout", &target])?;
            }
            remove_service_file(&file)?;
            plan == UninstallPlan::LeaveLoaded
        }
    };
    if still_running {
        println!(
            "the daemon the service started is still running, with its agents, and will not \
             start again at login. Until it stops, the service manager still restarts it if it \
             crashes; `dot-agent-deck daemon stop` stops it for good"
        );
    }
    Ok(())
}

fn remove_service_file(file: &Path) -> Result<(), String> {
    match std::fs::remove_file(file) {
        Ok(()) => {
            println!("removed {}", file.display());
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("not installed: {} does not exist", file.display());
            Ok(())
        }
        Err(e) => Err(format!("could not remove {}: {e}", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use spec::spec;

    fn spec() -> ServiceSpec {
        ServiceSpec {
            binary: "/home/u/.local/bin/dot-agent-deck".into(),
            env: vec![("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS".into(), "0".into())],
        }
    }

    fn spec_with_doorbell_overrides(manager: ServiceManager) -> ServiceSpec {
        ServiceSpec {
            env: carried_env(manager, |name| match name {
                "DOT_AGENT_DECK_DOORBELL_CLAUDE" => Some("0".into()),
                "DOT_AGENT_DECK_DOORBELL_CODEX" => Some("off".into()),
                _ => None,
            })
            .unwrap(),
            ..spec()
        }
    }

    #[test]
    fn systemd_unit_runs_serve_restarts_on_failure_and_starts_with_the_user_manager() {
        let unit =
            render_systemd_unit(&spec_with_doorbell_overrides(ServiceManager::Systemd)).unwrap();
        assert!(unit.contains("ExecStart=\"/home/u/.local/bin/dot-agent-deck\" daemon serve\n"));
        assert!(unit.contains("Environment=\"DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0\"\n"));
        assert!(
            unit.contains("Environment=\"DOT_AGENT_DECK_DOORBELL_CLAUDE=0\"\n"),
            "{unit}"
        );
        assert!(
            unit.contains("Environment=\"DOT_AGENT_DECK_DOORBELL_CODEX=off\"\n"),
            "{unit}"
        );
        assert!(unit.contains("Restart=on-failure\n"));
        assert!(!unit.contains("Restart=always"));
        // Issue #2861: a stop and the restart after it fit in an upgrade's
        // wait, and leave the daemon's own drain room.
        assert!(unit.contains("RestartSec=2\nTimeoutStopSec=10\n"), "{unit}");
        let stop = std::time::Duration::from_secs(10);
        assert!(stop + std::time::Duration::from_secs(2) < crate::daemon_upgrade::VERIFY_TIMEOUT);
        assert!(
            stop > crate::agent_pty::AGENT_TERMINATE_GRACE + crate::work_journal::SHUTDOWN_DRAIN
        );
        // Issue #1897: the subtree agent cgroups are made in.
        assert!(unit.contains("Delegate=yes\n"), "{unit}");
        // Issue #2665: an OOM kill of one agent's build must not stop the
        // unit, and with it the daemon and every other agent.
        assert!(unit.contains("\nOOMPolicy=continue\n"), "{unit}");
        assert_eq!(unit.matches("OOMPolicy=").count(), 1, "{unit}");
        let service = &unit[unit.find("[Service]").unwrap()..unit.find("[Install]").unwrap()];
        assert!(service.contains("\nOOMPolicy=continue\n"), "{unit}");
        assert!(unit.contains("WantedBy=default.target\n"));
        assert!(unit.contains("WorkingDirectory=~\n"));
    }

    #[test]
    fn systemd_unit_escapes_specifiers_variables_and_quotes() {
        let unit = render_systemd_unit(&ServiceSpec {
            binary: "/opt/my $dir/100%/\"x\"\\dot-agent-deck".into(),
            env: vec![("DOT_AGENT_DECK_STATE_DIR".into(), "/s/50%".into())],
        })
        .unwrap();
        assert!(
            unit.contains(r#"ExecStart="/opt/my $$dir/100%%/\"x\"\\dot-agent-deck" daemon serve"#),
            "{unit}"
        );
        assert!(unit.contains(r#"Environment="DOT_AGENT_DECK_STATE_DIR=/s/50%%""#));
    }

    #[test]
    fn a_newline_cannot_inject_a_directive() {
        let mut bad = spec();
        bad.binary = "/x\nExecStartPre=/bin/evil".into();
        assert!(render_systemd_unit(&bad).is_err());
        assert!(render_launchd_plist(&bad, Path::new("/h")).is_err());
        let mut bad = spec();
        bad.env
            .push(("DOT_AGENT_DECK_SOCKET".into(), "/a\n[Service]".into()));
        assert!(render_systemd_unit(&bad).is_err());
        assert!(render_launchd_plist(&bad, Path::new("/h")).is_err());
        assert!(render_launchd_plist(&spec(), Path::new("/h\n")).is_err());
        for manager in [ServiceManager::Systemd, ServiceManager::Launchd] {
            for name in [
                "DOT_AGENT_DECK_DOORBELL_CLAUDE",
                "DOT_AGENT_DECK_DOORBELL_CODEX",
            ] {
                let bad = ServiceSpec {
                    env: carried_env(manager, |key| {
                        (key == name).then(|| "0\nRestart=always".into())
                    })
                    .unwrap(),
                    ..spec()
                };
                assert!(render_systemd_unit(&bad).is_err(), "{manager:?}: {name}");
                assert!(
                    render_launchd_plist(&bad, Path::new("/h")).is_err(),
                    "{manager:?}: {name}"
                );
            }
        }
    }

    // Unix only: the service is a systemd unit or a launchd agent, which exist
    // on Linux and macOS alone (`for_this_platform` refuses on Windows), and
    // its paths are Unix paths, which Windows does not read as absolute.
    #[cfg(unix)]
    #[test]
    fn launchd_plist_restarts_only_on_failure_and_escapes_xml() {
        let plist = render_launchd_plist(
            &ServiceSpec {
                binary: "/Users/a&b/<bin>/dot-agent-deck".into(),
                env: spec_with_doorbell_overrides(ServiceManager::Launchd).env,
            },
            Path::new("/Users/u"),
        )
        .unwrap();
        assert!(plist.contains("<key>WorkingDirectory</key>\n  <string>/Users/u</string>"));
        assert!(plist.contains("<string>/Users/u/Library/Logs/dot-agent-deck.log</string>"));
        assert!(plist.contains("<string>/Users/a&amp;b/&lt;bin&gt;/dot-agent-deck</string>"));
        assert!(plist.contains(
            "<key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>"
        ));
        assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"));
        assert!(
            plist.contains("<key>DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS</key>\n    <string>0</string>")
        );
        assert!(
            plist.contains("<key>DOT_AGENT_DECK_DOORBELL_CLAUDE</key>\n    <string>0</string>"),
            "{plist}"
        );
        assert!(
            plist.contains("<key>DOT_AGENT_DECK_DOORBELL_CODEX</key>\n    <string>off</string>"),
            "{plist}"
        );
        assert!(plist.contains(&format!("<string>{LAUNCHD_LABEL}</string>")));
    }

    #[test]
    fn service_files_live_where_each_manager_reads_them() {
        let home = Path::new("/home/u");
        assert_eq!(
            ServiceManager::Systemd.service_file(home, None),
            Path::new("/home/u/.config/systemd/user/dot-agent-deck.service")
        );
        assert_eq!(
            ServiceManager::Systemd.service_file(home, Some(Path::new("/cfg"))),
            Path::new("/cfg/systemd/user/dot-agent-deck.service")
        );
        assert_eq!(
            ServiceManager::Launchd.service_file(Path::new("/Users/u"), None),
            Path::new("/Users/u/Library/LaunchAgents/ai.devopstoolkit.dot-agent-deck.plist")
        );
        assert_eq!(
            ServiceManager::TaskScheduler
                .service_file(Path::new("/Users/u"), Some(Path::new("/x"))),
            Path::new("/Users/u")
                .join("AppData")
                .join("Local")
                .join("dot-agent-deck")
                .join("daemon-task.xml")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_installs_a_task_scheduler_task() {
        assert_eq!(
            ServiceManager::for_this_platform(),
            Some(ServiceManager::TaskScheduler)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_installs_a_systemd_unit() {
        assert_eq!(
            ServiceManager::for_this_platform(),
            Some(ServiceManager::Systemd)
        );
    }

    fn windows_spec() -> ServiceSpec {
        ServiceSpec {
            binary: r"C:\Users\u\.local\bin\dot-agent-deck.exe".into(),
            env: vec![
                ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS".into(), "0".into()),
                (
                    "DOT_AGENT_DECK_STATE_DIR".into(),
                    r"C:\Users\u\My State".into(),
                ),
                ("DOT_AGENT_DECK_DOORBELL_CLAUDE".into(), "0".into()),
            ],
        }
    }

    const SID: &str = "S-1-5-21-1-2-3-1001";

    fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
        let from = text
            .find(start)
            .unwrap_or_else(|| panic!("no {start}:\n{text}"));
        let to = text
            .find(end)
            .unwrap_or_else(|| panic!("no {end}:\n{text}"));
        &text[from..to]
    }

    /// PRD #164 D5-a: the logon task is the user's own, needs no
    /// administrator rights, and has none of Task Scheduler's defaults that
    /// would stop a daemon (the three-day limit, the battery stops, the idle
    /// stop, below-normal priority).
    #[test]
    fn task_xml_runs_supervise_at_the_users_logon_without_limits_or_admin() {
        let xml = render_task_xml(&windows_spec(), SID, Path::new(r"C:\Users\u")).unwrap();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n"));
        let trigger = between(&xml, "<LogonTrigger>", "</LogonTrigger>");
        assert!(
            trigger.contains(&format!("<UserId>{SID}</UserId>")),
            "{xml}"
        );
        assert!(trigger.contains("<Enabled>true</Enabled>"), "{xml}");
        assert_eq!(xml.matches("<LogonTrigger>").count(), 1, "{xml}");
        assert!(!xml.contains("<BootTrigger>"), "{xml}");
        let principal = between(&xml, "<Principal ", "</Principal>");
        assert!(
            principal.contains(&format!("<UserId>{SID}</UserId>")),
            "{xml}"
        );
        assert!(
            principal.contains("<LogonType>InteractiveToken</LogonType>"),
            "{xml}"
        );
        assert!(
            principal.contains("<RunLevel>LeastPrivilege</RunLevel>"),
            "{xml}"
        );
        assert!(!xml.contains("HighestAvailable"), "{xml}");
        assert!(!xml.contains("Password"), "{xml}");
        let settings = between(&xml, "<Settings>", "</Settings>");
        for setting in [
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<StopOnIdleEnd>false</StopOnIdleEnd>",
            "<RunOnlyIfIdle>false</RunOnlyIfIdle>",
            "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
            "<Priority>5</Priority>",
            "<Enabled>true</Enabled>",
        ] {
            assert!(settings.contains(setting), "missing {setting}:\n{xml}");
        }
        let exec = between(&xml, "<Exec>", "</Exec>");
        assert!(
            exec.contains(r"<Command>C:\Users\u\.local\bin\dot-agent-deck.exe</Command>"),
            "{xml}"
        );
        assert!(
            exec.contains(concat!(
                "<Arguments>daemon supervise --env DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 ",
                r"--env &quot;DOT_AGENT_DECK_STATE_DIR=C:\Users\u\My State&quot; ",
                "--env DOT_AGENT_DECK_DOORBELL_CLAUDE=0</Arguments>"
            )),
            "{xml}"
        );
        assert!(
            exec.contains(r"<WorkingDirectory>C:\Users\u</WorkingDirectory>"),
            "{xml}"
        );
        assert!(xml.contains("DOT Deck (dot-agent-deck)"), "{xml}");
    }

    #[test]
    fn task_xml_escapes_paths_with_spaces_and_ampersands() {
        let spec = ServiceSpec {
            binary: r"C:\Program Files\R&D <deck>\dot-agent-deck.exe".into(),
            env: vec![("DOT_AGENT_DECK_CONFIG".into(), r"C:\A&B\c'd.toml".into())],
        };
        let xml = render_task_xml(&spec, r"CORP\R&D", Path::new(r"C:\Users\R&D")).unwrap();
        assert!(
            xml.contains(
                r"<Command>&quot;C:\Program Files\R&amp;D &lt;deck&gt;\dot-agent-deck.exe&quot;</Command>"
            ),
            "{xml}"
        );
        assert!(
            xml.contains(r"--env DOT_AGENT_DECK_CONFIG=C:\A&amp;B\c&apos;d.toml</Arguments>"),
            "{xml}"
        );
        assert!(xml.contains(r"<UserId>CORP\R&amp;D</UserId>"), "{xml}");
        assert!(
            xml.contains(r"<WorkingDirectory>C:\Users\R&amp;D</WorkingDirectory>"),
            "{xml}"
        );
        // Only the escapes: no raw `&` survives outside an entity.
        let raw_amp = xml.match_indices('&').any(|(i, _)| {
            !["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"]
                .iter()
                .any(|entity| xml[i..].starts_with(entity))
        });
        assert!(!raw_amp, "{xml}");
    }

    #[test]
    fn task_xml_refuses_what_task_scheduler_would_rewrite_or_split() {
        let home = Path::new(r"C:\Users\u");
        let mut bad = windows_spec();
        bad.binary = r"C:\%USERPROFILE%\dot-agent-deck.exe".into();
        assert!(render_task_xml(&bad, SID, home).is_err());
        let mut bad = windows_spec();
        bad.binary = r#"C:\x"y.exe"#.into();
        assert!(render_task_xml(&bad, SID, home).is_err());
        let mut bad = windows_spec();
        bad.env
            .push(("DOT_AGENT_DECK_SOCKET".into(), r"\\.\pipe\%x%".into()));
        assert!(render_task_xml(&bad, SID, home).is_err());
        assert!(render_task_xml(&windows_spec(), SID, Path::new(r"C:\%HOME%")).is_err());
        let mut bad = windows_spec();
        bad.env
            .push(("DOT_AGENT_DECK_SOCKET".into(), "a\r\n--env X=y".into()));
        assert!(render_task_xml(&bad, SID, home).is_err());
        assert!(render_task_xml(&windows_spec(), "S-1\n", home).is_err());
    }

    /// The task's arguments are split by the C runtime's rules before clap
    /// hands them to `daemon supervise`.
    #[test]
    fn windows_arguments_are_quoted_as_command_line_to_argv_reads_them() {
        assert_eq!(windows_quoted_arg("plain"), "plain");
        assert_eq!(windows_quoted_arg(r"C:\a\b"), r"C:\a\b");
        assert_eq!(windows_quoted_arg(""), r#""""#);
        assert_eq!(windows_quoted_arg("a b"), r#""a b""#);
        // Trailing backslashes before the closing quote are doubled.
        assert_eq!(windows_quoted_arg(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(windows_quoted_arg(r#"say "hi""#), r#""say \"hi\"""#);
        // Backslashes before an escaped quote are doubled, others are not.
        assert_eq!(windows_quoted_arg(r#"a\"b c"#), r#""a\\\"b c""#);
        assert_eq!(windows_quoted_arg(r"a\b c"), r#""a\b c""#);
        assert_eq!(task_arguments(&[]).unwrap(), "daemon supervise");
    }

    /// Two accounts called `alice`, one local and one of a domain, have
    /// different SIDs, and a renamed account keeps its own.
    #[test]
    fn the_task_name_is_per_account_and_needs_no_quoting() {
        let (local, domain) = ("S-1-5-21-1-2-3-1001", "S-1-5-21-7-8-9-1001");
        assert_eq!(
            task_name(local),
            "dot-agent-deck-daemon-S-1-5-21-1-2-3-1001"
        );
        assert_ne!(task_name(local), task_name(domain));
        assert!(
            task_name(local)
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        );
    }

    #[test]
    fn a_shim_names_the_program_it_starts() {
        use crate::platform::paths::shim_target;
        let target = r"C:\Users\u\scoop\apps\dot-agent-deck\current\dot-agent-deck.exe";
        for text in [
            format!("path = \"{target}\""),
            format!("\u{feff}path = {target}\r\nargs = daemon\r\n"),
        ] {
            assert_eq!(shim_target(&text), Some(PathBuf::from(target)));
        }
        assert_eq!(shim_target("args = x"), None);
    }

    /// PRD #2828: the task runs the program behind Scoop's shim, through the
    /// folder an update keeps, and that program is the one whose owner and
    /// folders are judged.
    #[test]
    fn the_logon_task_runs_the_program_behind_scoops_shim() {
        let dir = crate::test_temp::tempdir().unwrap();
        let exe = dir.path().join("shims").join("dot-agent-deck.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let installed = exe.to_string_lossy().into_owned();
        assert_eq!(logon_task_program(&installed), installed, "no shim");

        let app = r"C:\Users\u\scoop\apps\dot-agent-deck";
        let shim = exe.with_extension("shim");
        let current = format!(r"{app}\current\dot-agent-deck.exe");
        std::fs::write(&shim, format!("path = \"{current}\"\r\n")).unwrap();
        assert_eq!(logon_task_program(&installed), current);
        // A folder an update removes, and a shim that names nothing.
        for text in [
            format!("path = \"{app}\\0.60.0\\dot-agent-deck.exe\""),
            "args = x".to_string(),
        ] {
            std::fs::write(&shim, text).unwrap();
            assert_eq!(logon_task_program(&installed), installed);
        }

        std::fs::write(&shim, format!("path = \"{current}\"")).unwrap();
        let program = logon_task_program(&installed);
        let judged = std::cell::RefCell::new(Vec::new());
        let refused = refuse_replaceable_binary(&program, |path| {
            judged.borrow_mut().push(path.to_path_buf());
            (path == Path::new(&current)).then(|| "because".to_string())
        });
        assert!(refused.unwrap_err().contains(&current));
        assert_eq!(*judged.borrow(), [PathBuf::from(&current)]);

        // Installing over a task that still runs the shim replaces it.
        let spec = |binary: String| ServiceSpec {
            binary,
            ..windows_spec()
        };
        let xml = |binary| render_task_xml(&spec(binary), "S-1-5-21-1", Path::new("C:\\")).unwrap();
        assert_ne!(xml(installed), xml(program));
        assert!(schtasks_create(Path::new("t.xml"), "t").contains(&"/F".to_string()));
    }

    #[test]
    fn a_binary_another_account_could_replace_is_refused_through_its_shim_too() {
        let dir = crate::test_temp::tempdir().unwrap();
        let exe = dir.path().join("dot-agent-deck.exe");
        let shim = dir.path().join("dot-agent-deck.shim");
        let target = dir.path().join("app").join("dot-agent-deck.exe");
        let refusal = |foreign: Option<&Path>| {
            refuse_replaceable_binary(&exe.to_string_lossy(), |path| {
                (Some(path) == foreign).then(|| "because".to_string())
            })
        };
        assert_eq!(refusal(None), Ok(()));
        let message = refusal(Some(&exe)).unwrap_err();
        assert!(
            message.contains("because") && message.contains("in your user profile"),
            "{message}"
        );
        assert_eq!(refusal(Some(&target)), Ok(()), "no shim, no target");

        std::fs::write(&shim, format!("path = \"{}\"", target.display())).unwrap();
        assert_eq!(refusal(None), Ok(()));
        assert!(refusal(Some(&shim)).is_err());
        assert!(refusal(Some(&target)).is_err());
        std::fs::write(&shim, "nothing").unwrap();
        assert!(refusal(None).is_err(), "what it starts is unknown");
    }

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn task_install_registers_and_starts_only_when_nothing_runs() {
        let xml = r"C:\Users\u\AppData\Local\dot-agent-deck\daemon-task.xml";
        let name = "dot-agent-deck-daemon-u";
        let create = argv(&["/Create", "/XML", xml, "/TN", name, "/F"]);
        let run = argv(&["/Run", "/TN", name]);
        assert_eq!(
            task_install_steps(InstallPlan::EnableAndStart, Path::new(xml), name),
            vec![create.clone(), run]
        );
        for plan in [InstallPlan::EnableKeepRunning, InstallPlan::EnableOnly] {
            assert_eq!(
                task_install_steps(plan, Path::new(xml), name),
                vec![create.clone()],
                "{plan:?} must not start anything"
            );
        }
    }

    /// Scenario: the program of a rendered logon task is read back for a path with
    /// spaces and an ampersand, and compared with this copy's: the same file in
    /// another case is this copy, and one in another folder is not.
    #[test]
    fn a_logon_task_is_this_copys_only_when_it_runs_this_file() {
        for binary in [
            r"C:\Users\R&D me\AppData\Local\DOT Deck\dot-agent-deck.exe",
            r"C:\tools\dot-agent-deck.exe",
        ] {
            let spec = ServiceSpec {
                binary: binary.into(),
                env: Vec::new(),
            };
            let xml = render_task_xml(&spec, "S-1-5-21-1", Path::new(r"C:\Users\me")).unwrap();
            let program = task_xml_program(&xml).unwrap();
            assert_eq!(program, binary);
            assert!(is_same_program(&program, Path::new(&binary.to_uppercase())));
            assert!(!is_same_program(
                &program,
                Path::new(r"C:\other\dot-agent-deck.exe")
            ));
        }
        assert_eq!(task_xml_program("<Task></Task>"), None);
    }

    /// Uninstall deletes the task and never `/End`s it: ending it would stop
    /// the running supervisor, which the Unix paths never do to a running
    /// service.
    #[test]
    fn task_uninstall_deletes_a_registered_task_and_never_ends_it() {
        let name = "dot-agent-deck-daemon-u";
        assert_eq!(
            task_uninstall_steps(true, name),
            vec![argv(&["/Delete", "/TN", name, "/F"])]
        );
        assert!(task_uninstall_steps(false, name).is_empty());
        assert_eq!(schtasks_query(name), argv(&["/Query", "/TN", name]));
        for steps in [
            task_uninstall_steps(true, name),
            task_install_steps(InstallPlan::EnableAndStart, Path::new("x"), name),
        ] {
            assert!(!steps.iter().flatten().any(|a| a == "/End"), "{steps:?}");
        }
    }

    /// Scenario: On Windows, render the logon task for a binary and a state
    /// directory whose paths hold spaces and an ampersand, register it under a
    /// test-unique name with the same `schtasks /Create /XML` invocation
    /// `daemon install` makes, read the registered definition back with
    /// `schtasks /Query /XML`, then delete it the way `daemon uninstall` does
    /// and confirm Task Scheduler no longer knows it.
    #[cfg(windows)]
    #[spec("daemon/service/009")]
    #[test]
    fn service_009_windows_task_scheduler_accepts_the_task_and_deletes_it() {
        struct Delete(String);
        impl Drop for Delete {
            fn drop(&mut self) {
                let _ = schtasks(&schtasks_delete(&self.0));
            }
        }
        let dir = crate::test_temp::tempdir().unwrap();
        let name = format!(
            "dot-agent-deck-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let sid = crate::platform::paths::current_user_sid().unwrap();
        let spec = ServiceSpec {
            binary: r"C:\Program Files\R&D deck\dot-agent-deck.exe".into(),
            env: vec![
                (IDLE_SHUTDOWN_ENV.0.into(), IDLE_SHUTDOWN_ENV.1.into()),
                (
                    "DOT_AGENT_DECK_STATE_DIR".into(),
                    dir.path().join("R&D state").to_string_lossy().into_owned(),
                ),
            ],
        };
        let xml = render_task_xml(&spec, &sid, dir.path()).unwrap();
        let file = dir.path().join(TASK_XML_FILE);
        std::fs::write(&file, utf16le_with_bom(&xml)).unwrap();
        let steps = task_install_steps(InstallPlan::EnableOnly, &file, &name);
        assert_eq!(
            steps.len(),
            1,
            "registering only, never starting: {steps:?}"
        );
        let _cleanup = Delete(name.clone());
        let created = schtasks(&steps[0]).unwrap();
        assert!(
            created.status.success(),
            "schtasks /Create refused the task: {}\n{}\n{xml}",
            String::from_utf8_lossy(&created.stdout),
            String::from_utf8_lossy(&created.stderr)
        );
        assert!(schtasks(&schtasks_query(&name)).unwrap().status.success());
        assert_eq!(
            foreign_task(&name),
            Ok(None),
            "the user's own task must stay theirs to update: {:?}",
            crate::platform::task_scheduler::security_descriptor(&name)
        );
        assert_eq!(
            registered_task_program(&name),
            Ok(Some(spec.binary.clone()))
        );
        assert_eq!(registered_task_program(&format!("{name}-none")), Ok(None));

        let mut query = schtasks_query(&name);
        query.push("/XML".into());
        let out = schtasks(&query).unwrap();
        assert!(out.status.success(), "{out:?}");
        // `/Query /XML` writes UTF-16 to a pipe on some builds, the console
        // code page on others.
        let stdout = out
            .stdout
            .strip_prefix(&[0xFF, 0xFE])
            .unwrap_or(&out.stdout);
        let registered = if stdout.iter().filter(|b| **b == 0).count() * 4 > stdout.len() {
            let units: Vec<u16> = stdout
                .as_chunks::<2>()
                .0
                .iter()
                .map(|unit| u16::from_le_bytes(*unit))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(stdout).into_owned()
        };
        for expected in [
            "<LogonType>InteractiveToken</LogonType>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<LogonTrigger>",
            "R&amp;D deck",
            "daemon supervise --env DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0",
        ] {
            assert!(
                registered.contains(expected),
                "the registered task lacks {expected}:\n{registered}"
            );
        }

        // `LeastPrivilege` is Task Scheduler's default run level, which it
        // leaves out when it writes the definition back (measured on the
        // `build-windows` runner); what must never appear is elevation.
        assert!(
            !registered.contains("HighestAvailable"),
            "the registered task runs elevated:\n{registered}"
        );
        assert!(
            !registered.contains("<RunLevel>")
                || registered.contains("<RunLevel>LeastPrivilege</RunLevel>"),
            "{registered}"
        );

        for step in task_uninstall_steps(true, &name) {
            let out = schtasks(&step).unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        assert!(
            !schtasks(&schtasks_query(&name)).unwrap().status.success(),
            "the task is still registered after the uninstall step"
        );
        assert_eq!(foreign_task(&name), Ok(None), "no task, so nobody's");
    }

    /// A program called `schtasks.exe` in the deck's own folder is what
    /// starting `schtasks` by name runs, and must not be what the deck runs.
    #[cfg(windows)]
    #[test]
    fn schtasks_is_windows_own_even_with_one_beside_the_deck() {
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let planted = std::env::current_exe()
            .unwrap()
            .with_file_name("schtasks.exe");
        let other = crate::platform::exe_lookup::system_program("hostname.exe").unwrap();
        std::fs::copy(other, &planted).expect("plant the program");
        let _remove = Remove(planted);

        let is_schtasks = |out: std::process::Output| {
            String::from_utf8_lossy(&out.stdout)
                .to_uppercase()
                .contains("SCHTASKS")
        };
        assert!(
            !is_schtasks(run_tool("schtasks", &["/?"]).unwrap()),
            "started by name it is the planted one, or this test shows nothing"
        );
        assert!(is_schtasks(schtasks(&["/?".to_string()]).unwrap()));
    }

    /// Scenario: On the Windows CI runner, create two ordinary accounts and have one register a task under a name, with permissions that let everyone change it. The check `daemon install` and `daemon uninstall` make before touching a task must refuse it and name that account. Then have the other account replace the task as `schtasks /Create /F` does, and print whether the first one can still change what it runs.
    #[cfg(windows)]
    #[spec("daemon/service/012")]
    #[test]
    fn service_012_a_task_another_account_registered_is_refused_second_account() {
        use crate::platform::second_account::SecondAccount;
        use crate::platform::task_scheduler::{
            disable_then_delete_here, register_here, security_descriptor, security_descriptor_here,
        };

        struct Delete(String);
        impl Drop for Delete {
            fn drop(&mut self) {
                let _ = schtasks(&schtasks_delete(&self.0));
            }
        }
        let Some(other) = SecondAccount::create() else {
            return;
        };
        let user = SecondAccount::create().expect("a second one");
        let spec = ServiceSpec {
            binary: r"C:\Windows\System32\hostname.exe".into(),
            env: Vec::new(),
        };
        let task_for = |account: &SecondAccount| {
            let computer = std::env::var("COMPUTERNAME").unwrap();
            let account = format!(r"{computer}\{}", account.name());
            render_task_xml(&spec, &account, Path::new(r"C:\")).unwrap()
        };
        for (case, sddl) in [("default", None), ("open", Some("D:(A;;FA;;;WD)"))] {
            let name = format!("dot-agent-deck-test-{case}-{}", std::process::id());
            let _cleanup = Delete(name.clone());
            other
                .run(|| register_here(&name, &task_for(&other), sddl))
                .expect("an ordinary account can register a task of any name");
            eprintln!("{case}: registered as {:?}", security_descriptor(&name));
            let refusal = refuse_foreign_task(&name).unwrap_err();
            assert!(
                refusal.contains(other.name()) && refusal.contains("schtasks /Delete"),
                "{refusal}"
            );

            eprintln!(
                "{case}: the user reads {:?}",
                user.run(|| security_descriptor_here(&name))
            );
            let replaced = user.run(|| register_here(&name, &task_for(&user), None));
            eprintln!("{case}: the user replaces it: {replaced:?}");
            let after = security_descriptor(&name);
            eprintln!("{case}: it is then {after:?}");
            if replaced.is_ok() {
                let refusal = refuse_foreign_task(&name).unwrap_err();
                assert!(
                    refusal.contains(other.name()),
                    "it is the other account's even after the user replaced it: {refusal}"
                );
            }
            eprintln!(
                "{case}: the other account registers it to run as the user: {:?}",
                other.run(|| register_here(&name, &task_for(&user), None))
            );
            eprintln!(
                "{case}: the other account disables, then deletes it: {:?}",
                other.run(|| disable_then_delete_here(&name))
            );
        }
    }

    #[test]
    fn the_task_xml_is_written_as_utf16_with_a_byte_order_mark() {
        assert_eq!(
            utf16le_with_bom("<a/>"),
            vec![0xFF, 0xFE, b'<', 0, b'a', 0, b'/', 0, b'>', 0]
        );
        assert_eq!(utf16le_with_bom("ë"), vec![0xFF, 0xFE, 0xEB, 0x00]);
    }

    // Unix only: the service is a systemd unit or a launchd agent, which exist
    // on Linux and macOS alone (`for_this_platform` refuses on Windows), and
    // its paths are Unix paths, which Windows does not read as absolute.
    #[cfg(unix)]
    #[test]
    fn carried_env_keeps_the_endpoint_overrides_and_nothing_else() {
        let lookup = |name: &str| match name {
            "DOT_AGENT_DECK_ATTACH_SOCKET" => Some("/s/attach.sock".to_string()),
            "DOT_AGENT_DECK_SOCKET" => Some(String::new()),
            "TMPDIR" => Some("/var/folders/x/T/".to_string()),
            "DOT_AGENT_DECK_SCHEDULES" => Some("/s/schedules.toml".to_string()),
            "ANTHROPIC_API_KEY" => Some("secret".to_string()),
            _ => None,
        };
        let systemd = carried_env(ServiceManager::Systemd, lookup).unwrap();
        assert_eq!(
            systemd,
            vec![
                ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS".into(), "0".into()),
                (
                    "DOT_AGENT_DECK_ATTACH_SOCKET".into(),
                    "/s/attach.sock".into()
                ),
                (
                    "DOT_AGENT_DECK_SCHEDULES".into(),
                    "/s/schedules.toml".into()
                ),
            ]
        );
        let launchd = carried_env(ServiceManager::Launchd, lookup).unwrap();
        assert_eq!(
            launchd.last(),
            Some(&("TMPDIR".to_string(), "/var/folders/x/T/".to_string()))
        );
        assert!(!launchd.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY"));
    }

    #[test]
    fn carried_env_refuses_a_relative_override() {
        let err = carried_env(ServiceManager::Systemd, |name| {
            (name == "DOT_AGENT_DECK_STATE_DIR").then(|| "state".to_string())
        })
        .unwrap_err();
        assert!(err.contains("DOT_AGENT_DECK_STATE_DIR"), "{err}");
    }

    #[test]
    fn carried_env_preserves_nonempty_doorbell_scalars_and_omits_empty_ones() {
        for manager in [ServiceManager::Systemd, ServiceManager::Launchd] {
            for name in [
                "DOT_AGENT_DECK_DOORBELL_CLAUDE",
                "DOT_AGENT_DECK_DOORBELL_CODEX",
            ] {
                for value in [
                    "0", "false", "off", "1", "true", "on", " OFF ", "invalid", "",
                ] {
                    let env = carried_env(manager, |key| (key == name).then(|| value.to_string()))
                        .unwrap();
                    let expected = if value.is_empty() {
                        spec().env
                    } else {
                        vec![
                            (IDLE_SHUTDOWN_ENV.0.into(), IDLE_SHUTDOWN_ENV.1.into()),
                            (name.into(), value.into()),
                        ]
                    };
                    assert_eq!(env, expected, "{manager:?}: {name}={value:?}");
                }
            }
        }
    }

    #[test]
    fn install_never_starts_beside_a_running_daemon() {
        let plan = |service_running, daemon_live| {
            plan_install(InstallObservation {
                service_running,
                daemon_live,
            })
        };
        assert_eq!(plan(false, false), InstallPlan::EnableAndStart);
        assert_eq!(plan(false, true), InstallPlan::EnableOnly);
        assert_eq!(plan(true, true), InstallPlan::EnableKeepRunning);
        assert_eq!(plan(true, false), InstallPlan::EnableKeepRunning);
    }

    /// Issue #1176: starting a loaded job must not `kickstart` it, which
    /// runs the definition launchd loaded rather than the plist on disk. An
    /// install while the service runs, then `daemon stop`, then a second
    /// install leaves the file unchanged and the loaded definition stale, so
    /// the choice cannot depend on whether this run changed the file.
    #[test]
    fn a_loaded_job_is_reloaded_never_kickstarted() {
        assert_eq!(launchd_start(false), LaunchdStart::Bootstrap);
        assert_eq!(launchd_start(true), LaunchdStart::Reload);
    }

    #[test]
    fn uninstall_never_unloads_a_job_with_a_process() {
        assert_eq!(plan_uninstall(true, true), UninstallPlan::LeaveLoaded);
        assert_eq!(plan_uninstall(true, false), UninstallPlan::Unload);
        assert_eq!(plan_uninstall(false, false), UninstallPlan::NothingLoaded);
    }

    #[test]
    fn launchd_job_pid_reads_only_a_pid_line() {
        let running = "gui/501/ai.devopstoolkit.dot-agent-deck = {\n\tactive count = 1\n\tstate = running\n\tpid = 4242\n\tlast exit code = 75\n}";
        assert_eq!(launchd_job_pid(running), Some(4242));
        let stopped = "gui/501/ai.devopstoolkit.dot-agent-deck = {\n\tstate = not running\n\tlast exit code = 0\n}";
        assert_eq!(launchd_job_pid(stopped), None);
        assert_eq!(launchd_job_pid(""), None);
    }

    #[test]
    #[cfg(unix)]
    fn ensure_private_file_creates_and_narrows_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::test_temp::tempdir().unwrap();
        let log = dir.path().join("Logs/dot-agent-deck.log");
        ensure_private_file(&log).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&log), 0o600);
        std::fs::write(&log, "kept").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        ensure_private_file(&log).unwrap();
        assert_eq!(mode(&log), 0o600);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "kept");
    }

    #[test]
    #[cfg(unix)]
    fn systemd_loads_only_the_written_file() {
        let dir = crate::test_temp::tempdir().unwrap();
        let written = dir.path().join("dot-agent-deck.service");
        std::fs::write(&written, "x").unwrap();
        assert!(systemd_loads(&format!("{}\n", written.display()), &written));
        let link = dir.path().join("link.service");
        std::os::unix::fs::symlink(&written, &link).unwrap();
        assert!(systemd_loads(&link.to_string_lossy(), &written));
        assert!(!systemd_loads(
            "/etc/systemd/user/dot-agent-deck.service",
            &written
        ));
        assert!(!systemd_loads("", &written));
    }

    #[test]
    fn write_service_file_creates_the_directory_and_reports_change() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = dir.path().join("a/b/unit.service");
        assert!(write_service_file(&path, "one").unwrap());
        assert!(!write_service_file(&path, "one").unwrap());
        assert!(write_service_file(&path, "two").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|name| name != "unit.service")
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    }

    #[test]
    fn linger_advice_only_for_an_explicit_no() {
        assert!(linger_is_off("no\n"));
        assert!(!linger_is_off("yes\n"));
        assert!(!linger_is_off(""));
    }
}

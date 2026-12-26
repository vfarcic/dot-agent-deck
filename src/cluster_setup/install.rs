//! **Install** on the settings screen: the cluster commands the setup agent
//! runs, run one step at a time, each reported as a line of progress.
//!
//! 1. **Check** the cluster (`cluster-deck check`); a failed line stops here.
//! 2. **Prepare** the namespace, the deck's keys and its values file
//!    (`cluster-deck prepare`).
//! 3. **Install** the chart with `helm`, or, on the
//!    **Prepare and show the command** route, stop and give the command and
//!    the values file to run or commit. That route still writes the
//!    namespace, the keys and the values file, so a client says what it
//!    writes, and where, before it runs ([`show_command_writes`]).
//! 4. **Start**: wait for `cluster-deck verify` to stop failing, as the pod
//!    comes up.
//! 5. **Add** the deck on this computer (`remote add --kubernetes`).
//!
//! Every step blocks: a client runs [`install`] on a thread of its own and
//! draws the [`Progress`] it is handed. Every value went through the form's
//! checks first ([`super::form::SetupForm::prepare_options`]), and nothing a
//! step reports repeats a refused value.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::form::SetupForm;
use super::tools::{Tool, ToolState};
use crate::cluster_deck_cli::{Report, check, outside_text, prepare, verify};
use crate::cluster_link::registry::ClusterDeckEntry;
use crate::substrate::check::PieceState;

/// How long the `helm` command may take; it does not wait for the pod.
const HELM_TIMEOUT: Duration = Duration::from_secs(300);
/// How much `helm` may print before it is stopped.
const HELM_OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
/// How long the deck's pod has to come up after the chart is installed.
pub const START_TIMEOUT: Duration = Duration::from_secs(300);
/// How often the start is looked at.
const START_POLL: Duration = Duration::from_secs(3);

/// One step of an install, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Check,
    Prepare,
    Helm,
    Start,
    Add,
}

impl Step {
    /// Every step, in order.
    pub const ALL: [Step; 5] = [
        Step::Check,
        Step::Prepare,
        Step::Helm,
        Step::Start,
        Step::Add,
    ];

    /// What both clients call it.
    pub fn label(self) -> &'static str {
        match self {
            Step::Check => "Check the cluster",
            Step::Prepare => "Prepare the namespace, the deck's keys and its values file",
            Step::Helm => "Install the chart with helm",
            Step::Start => "Wait for the deck to start",
            Step::Add => "Add the deck on this computer",
        }
    }
}

/// What happened to a step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "update", content = "text")]
pub enum StepUpdate {
    Running,
    /// A line of what the step is doing, such as what the pod waits for.
    Note(String),
    Done(String),
    Failed(String),
}

/// One line of progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub step: Step,
    pub update: StepUpdate,
}

/// How the chart goes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// Run `helm` here.
    Helm,
    /// Stop after **Prepare** and give the command and the values file.
    ShowCommand,
}

/// The settings screen's main button. It carries two answers that do not
/// depend on each other: the route (whether `helm` can run here) and whether
/// pressing it accepts an unread Substrate version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallButton {
    Install,
    /// The check's only objection is that Substrate's version could not be
    /// read; pressing it accepts that.
    InstallAnyway,
    /// No usable `helm` here: prepare the cluster, then show the command.
    ShowCommand,
    /// No usable `helm`, and Substrate's version could not be read: pressing
    /// it accepts that, then prepares and shows the command.
    ShowCommandAnyway,
}

impl InstallButton {
    /// Every button, in the order the desktop's copy of the words lists them.
    pub const ALL: [InstallButton; 4] = [
        InstallButton::Install,
        InstallButton::InstallAnyway,
        InstallButton::ShowCommand,
        InstallButton::ShowCommandAnyway,
    ];

    /// Its words, in both clients: what pressing it does.
    pub fn label(self) -> &'static str {
        match self {
            InstallButton::Install => "Install",
            InstallButton::InstallAnyway => "Install anyway",
            InstallButton::ShowCommand => "Prepare and show the command",
            InstallButton::ShowCommandAnyway => "Prepare and show the command anyway",
        }
    }

    /// The route it takes.
    pub fn route(self) -> Route {
        match self {
            InstallButton::ShowCommand | InstallButton::ShowCommandAnyway => Route::ShowCommand,
            InstallButton::Install | InstallButton::InstallAnyway => Route::Helm,
        }
    }

    /// Whether pressing it accepts an unread Substrate version.
    pub fn accepts_unread_substrate(self) -> bool {
        matches!(
            self,
            InstallButton::InstallAnyway | InstallButton::ShowCommandAnyway
        )
    }

    /// The button with this route that accepts an unread version.
    fn anyway(route: Route) -> Self {
        match route {
            Route::Helm => InstallButton::InstallAnyway,
            Route::ShowCommand => InstallButton::ShowCommandAnyway,
        }
    }
}

/// Whether the check's only objection to Substrate is that its version could
/// not be read: a warning on its line.
pub fn substrate_unread(report: &Report) -> bool {
    report
        .lines
        .iter()
        .any(|line| line.title == "Substrate" && line.state == PieceState::Warn)
}

/// The button for the latest check's `report`, if one ran, and `helm`.
pub fn install_button(report: Option<&Report>, helm: &ToolState) -> InstallButton {
    let route = if helm.usable() {
        Route::Helm
    } else {
        Route::ShowCommand
    };
    match (report, route) {
        (Some(report), _) if substrate_unread(report) => InstallButton::anyway(route),
        (_, Route::Helm) => InstallButton::Install,
        (_, Route::ShowCommand) => InstallButton::ShowCommand,
    }
}

/// Why an install on `route` stops when Substrate's version could not be
/// read and the person did not accept that: it names the button that does.
pub fn unread_refusal(route: Route) -> String {
    format!(
        "Substrate's version could not be read: press {} to go on all the same",
        InstallButton::anyway(route).label()
    )
}

/// What **Prepare and show the command** writes, and where, said before it
/// runs: the namespace and its label in the cluster, the deck's link Secrets
/// in that namespace, and the values file on this computer.
pub fn show_command_writes(form: &SetupForm, values_file: &Path) -> Vec<String> {
    use super::words::{WRITES_NAMESPACE, WRITES_SECRETS, WRITES_VALUES, fill};
    let target = form.target().shown();
    let (context, namespace) = (target.context, target.namespace);
    vec![
        fill(
            &fill(WRITES_NAMESPACE, "context", &context),
            "namespace",
            &namespace,
        ),
        fill(WRITES_SECRETS, "namespace", &namespace),
        fill(
            WRITES_VALUES,
            "path",
            &crate::cluster_deck_cli::shown_value(&values_file.to_string_lossy()),
        ),
    ]
}

/// What an install is asked.
#[derive(Debug, Clone)]
pub struct InstallRequest {
    pub form: SetupForm,
    pub route: Route,
    pub allow_unknown_substrate_version: bool,
    /// Where `prepare` writes the values; [`values_file_for`] by default.
    pub values_file: PathBuf,
    /// The remotes file this computer's decks are registered beside.
    pub remotes: PathBuf,
    /// How long the pod has to come up.
    pub start_timeout: Duration,
}

impl InstallRequest {
    /// A request with this computer's paths and the default time limit.
    pub fn new(form: SetupForm, button: InstallButton) -> Self {
        let remotes = crate::remote::default_remotes_path();
        let values_file = values_file_for(&remotes, &form);
        Self {
            form,
            route: button.route(),
            allow_unknown_substrate_version: button.accepts_unread_substrate(),
            values_file,
            remotes,
            start_timeout: START_TIMEOUT,
        }
    }
}

/// Where the values for the deck `form` describes are kept: a file of its
/// own beside the remotes file. Its name is the namespace and the deck's name,
/// which the form allows only as DNS labels, then a hash of the whole target:
/// the kubeconfig files kubectl reads for it, made absolute (see
/// `kubeconfig_identity`),
/// the context, the namespace and the name. So two targets get different
/// files (short of a collision of 64 bits of SHA-256), however their contexts
/// are spelled, and the same deck asked again keeps its own. It holds no secret; the keys are in the
/// cluster's Secrets.
pub fn values_file_for(remotes: &Path, form: &SetupForm) -> PathBuf {
    values_file_named(remotes, form)
}

/// The kubeconfig part of a values file's identity: the files kubectl reads
/// for this target, each made absolute against `cwd` as kubectl reads a
/// relative one. The field names one file; an empty field means kubectl's
/// default, the `KUBECONFIG` list (split as kubectl splits it, empty entries
/// left out) or else `~/.kube/config`. A path is not canonicalised, so two
/// spellings of one file (a symlink, `..`) still name two values files.
fn kubeconfig_identity(
    explicit: Option<&Path>,
    env: Option<std::ffi::OsString>,
    cwd: &Path,
    home: &Path,
) -> String {
    let resolve = |path: &Path| cwd.join(path).display().to_string();
    if let Some(path) = explicit {
        return resolve(path);
    }
    let listed: Vec<String> = env
        .as_deref()
        .map(|value| {
            std::env::split_paths(value)
                .filter(|entry| !entry.as_os_str().is_empty())
                .map(|entry| resolve(&entry))
                .collect()
        })
        .unwrap_or_default();
    if listed.is_empty() {
        return resolve(&home.join(".kube").join("config"));
    }
    listed.join("\n")
}

fn values_file_named(remotes: &Path, form: &SetupForm) -> PathBuf {
    use sha2::{Digest as _, Sha256};
    let label = |text: &str| -> String {
        text.chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(63)
            .collect()
    };
    let target = form.target();
    let kubeconfig = kubeconfig_identity(
        target.kubeconfig.as_deref(),
        std::env::var_os("KUBECONFIG"),
        &std::env::current_dir().unwrap_or_default(),
        &crate::platform::paths::home_dir(),
    );
    let digest = Sha256::digest(
        format!(
            "dot-agent-deck values file\0{kubeconfig}\0{}\0{}\0{}",
            target.context, target.namespace, target.name
        )
        .as_bytes(),
    );
    let hash: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    remotes.with_file_name("cluster-values").join(format!(
        "{}.{}.{hash}.yaml",
        label(&target.namespace),
        label(&target.name),
    ))
}

/// What **Prepare and show the command** gives: the command, the values
/// file and what follows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownCommand {
    /// The `helm` command that installs the deck, naming its context.
    pub helm: String,
    pub values_file: PathBuf,
    /// The values file's text, to commit where a GitOps tool reads it.
    pub values: String,
    /// The command that adds the deck here once it runs.
    pub add: String,
    /// The command that prints the Substrate owner's step.
    pub owner: String,
    /// What to do with what the commands hide, when they hide something.
    pub hidden: Option<String>,
}

/// How an install ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Installed and added on this computer.
    Added(ClusterDeckEntry),
    /// Prepared; the user runs the command.
    ShowCommand(ShownCommand),
}

/// Run the install, handing each line of progress to `progress`. An error is
/// the failed step's own words, also handed over as its
/// [`StepUpdate::Failed`].
pub fn install(
    request: &InstallRequest,
    progress: &mut dyn FnMut(Progress),
) -> Result<Outcome, String> {
    install_reading(request, &|path| std::fs::read_to_string(path), progress)
}

/// [`install`], reading the written values file back with `read`.
fn install_reading(
    request: &InstallRequest,
    read: &dyn Fn(&Path) -> std::io::Result<String>,
    progress: &mut dyn FnMut(Progress),
) -> Result<Outcome, String> {
    let mut report = |step: Step, update: StepUpdate| progress(Progress { step, update });
    let fail = |report: &mut dyn FnMut(Step, StepUpdate), step: Step, why: String| {
        report(step, StepUpdate::Failed(why.clone()));
        Err(why)
    };
    let refused = |refusals: Vec<super::form::Refusal>| {
        refusals
            .iter()
            .map(|r| format!("{}: {}", r.field.label(), r.message))
            .collect::<Vec<_>>()
            .join("; ")
    };

    // 1. Check.
    report(Step::Check, StepUpdate::Running);
    let options = match request
        .form
        .check_options(request.allow_unknown_substrate_version)
    {
        Ok(options) => options,
        Err(refusals) => return fail(&mut report, Step::Check, refused(refusals)),
    };
    let checked = match check::run(&options) {
        Ok(checked) => checked,
        Err(why) => return fail(&mut report, Step::Check, why),
    };
    if let Some(line) = checked.lines.iter().find(|l| l.state == PieceState::Fail) {
        return fail(
            &mut report,
            Step::Check,
            format!(
                "the check found a problem: {}: {}",
                line.title,
                crate::untrusted_text::escape_control_and_bidi(&line.message)
            ),
        );
    }
    if substrate_unread(&checked) && !request.allow_unknown_substrate_version {
        return fail(&mut report, Step::Check, unread_refusal(request.route));
    }
    report(
        Step::Check,
        StepUpdate::Done("nothing in the check stops the install".into()),
    );

    // 2. Prepare.
    report(Step::Prepare, StepUpdate::Running);
    if let Some(dir) = request.values_file.parent()
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        return fail(
            &mut report,
            Step::Prepare,
            format!(
                "the folder {} could not be made: {e}",
                crate::cluster_deck_cli::shown_value(&dir.to_string_lossy())
            ),
        );
    }
    let options = match request.form.prepare_options(
        &request.values_file,
        request.allow_unknown_substrate_version,
    ) {
        Ok(options) => options,
        Err(refusals) => return fail(&mut report, Step::Prepare, refused(refusals)),
    };
    let prepared = match prepare::run(&options) {
        Ok(prepared) => prepared,
        Err(why) => return fail(&mut report, Step::Prepare, why),
    };
    for line in &prepared.done {
        report(Step::Prepare, StepUpdate::Note(line.clone()));
    }
    report(
        Step::Prepare,
        StepUpdate::Done(format!("deck id {}", prepared.id)),
    );
    let target = options.target;

    // 3. Install, or show the command.
    if request.route == Route::ShowCommand {
        let values = match written_values(&request.values_file, read) {
            Ok(values) => values,
            Err(why) => return fail(&mut report, Step::Prepare, why),
        };
        return Ok(Outcome::ShowCommand(ShownCommand {
            helm: prepared.helm,
            values_file: request.values_file.clone(),
            values,
            add: target.add_command(),
            owner: prepared.owner,
            hidden: prepared.hidden,
        }));
    }
    report(Step::Helm, StepUpdate::Running);
    match run_helm(&prepared.helm_args) {
        Ok(()) => report(
            Step::Helm,
            StepUpdate::Done(format!(
                "release {} installed in namespace {}",
                target.shown().name,
                target.shown().namespace
            )),
        ),
        Err(why) if why.contains("a name that is still in use") => {
            let shown = target.shown();
            let why = format!(
                "namespace {} has a Helm release named {} that the check did not find, so nothing was installed. Choose another name for this deck, or run the check again.",
                shown.namespace, shown.name
            );
            return fail(&mut report, Step::Helm, why);
        }
        Err(why) => return fail(&mut report, Step::Helm, why),
    }

    // 4. Start.
    report(Step::Start, StepUpdate::Running);
    let started = wait_started(
        &|| verify::run(&target),
        request.start_timeout,
        &mut |note| report(Step::Start, StepUpdate::Note(note)),
    );
    if let Err(why) = started {
        return fail(&mut report, Step::Start, why);
    }
    report(
        Step::Start,
        StepUpdate::Done("the deck's pod runs as the chart made it".into()),
    );

    // 5. Add.
    report(Step::Add, StepUpdate::Running);
    let entry = ClusterDeckEntry {
        name: target.name.clone(),
        id: prepared.id.clone(),
        kubeconfig: target
            .kubeconfig
            .clone()
            .map(|path| std::path::absolute(&path).unwrap_or(path)),
        context: target.context.clone(),
        namespace: target.namespace.clone(),
    };
    let added = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("the deck could not be added: {e}"))
        .and_then(|runtime| {
            runtime.block_on(crate::cluster_link::add_deck(entry, true, &request.remotes))
        });
    match added {
        Ok(entry) => {
            report(
                Step::Add,
                StepUpdate::Done(format!(
                    "added as {name}: dot-agent-deck connect {name} opens it",
                    name = crate::deck_list::shown_field(&entry.name),
                )),
            );
            Ok(Outcome::Added(entry))
        }
        Err(why) => fail(&mut report, Step::Add, why),
    }
}

/// The values file `prepare` just wrote, to show beside the command that
/// reads it, or why it could not be read.
fn written_values(
    path: &Path,
    read: &dyn Fn(&Path) -> std::io::Result<String>,
) -> Result<String, String> {
    read(path).map_err(|e| {
        format!(
            "the values file {} was written and could not be read back: {e}. The command that installs the deck reads it, so it is not shown.",
            crate::cluster_deck_cli::shown_value(&path.to_string_lossy())
        )
    })
}

/// Wait until `check` finds the deck running as the chart made it, within
/// `timeout`: each new reason it does not yet goes to `note`. PRD #2662 M9e:
/// an upgrade and a changed credentials list wait the same way.
pub(crate) fn wait_started(
    check: &dyn Fn() -> Result<Report, String>,
    timeout: Duration,
    note: &mut dyn FnMut(String),
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut last_note = String::new();
    loop {
        let found = check();
        let failing = match &found {
            Ok(found) => found
                .lines
                .iter()
                .find(|l| l.state == PieceState::Fail)
                .map(|l| format!("{}: {}", l.title, l.message)),
            Err(why) => Some(why.clone()),
        };
        let Some(failing) = failing else {
            return Ok(());
        };
        let failing = crate::untrusted_text::escape_control_and_bidi(&failing);
        if Instant::now() >= deadline {
            return Err(format!(
                "the deck did not start within {} seconds: {failing}",
                timeout.as_secs()
            ));
        }
        if failing != last_note {
            note(failing.clone());
            last_note = failing;
        }
        std::thread::sleep(START_POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// Run `helm` with `args`, within its time and output limits; what it said
/// when it fails is shown as text from outside.
pub(crate) fn run_helm(args: &[String]) -> Result<(), String> {
    helm_output(&Tool::Helm.program(), args)
        .map(|_| ())
        .map_err(|e| match e {
            HelmError::Missing => format!("{e}, or use Prepare and show the command"),
            HelmError::Failed(why) => why,
        })
}

/// [`run_helm`] with `program` for `helm` (PRD #2662 M9e: a test's stand-in).
pub(crate) fn run_helm_with(program: &std::ffi::OsStr, args: &[String]) -> Result<(), String> {
    helm_output(program, args)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Why a `helm` command gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HelmError {
    /// `helm` is not on this computer.
    Missing,
    /// It ran, or was stopped; the reason, escaped and cut.
    Failed(String),
}

impl HelmError {
    /// Whether the cluster refused the request for lack of permission.
    pub(crate) fn is_forbidden(&self) -> bool {
        matches!(self, Self::Failed(said) if said.contains("forbidden"))
    }
}

impl std::fmt::Display for HelmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("helm was not found: install it"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// [`run_helm_with`], answering what `helm` printed.
pub(crate) fn helm_output(program: &std::ffi::OsStr, args: &[String]) -> Result<String, HelmError> {
    let run = async {
        let mut child = tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied => {
                    HelmError::Missing
                }
                _ => HelmError::Failed(format!("helm could not be started: {e}")),
            })?;
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let finish = async {
            tokio::try_join!(
                crate::cluster_deck_cli::read_up_to(out, HELM_OUTPUT_LIMIT),
                crate::cluster_deck_cli::read_up_to(err, HELM_OUTPUT_LIMIT),
                async {
                    child.wait().await.map_err(|e| {
                        crate::cluster_deck_cli::KubectlError::Failed(format!(
                            "helm did not finish: {e}"
                        ))
                    })
                },
            )
        };
        let why = match tokio::time::timeout(HELM_TIMEOUT, finish).await {
            Ok(Ok((stdout, _, status))) if status.success() => {
                return Ok(String::from_utf8_lossy(&stdout).into_owned());
            }
            Ok(Ok((_, stderr, status))) => {
                let said = String::from_utf8_lossy(&stderr);
                return Err(HelmError::Failed(if said.trim().is_empty() {
                    format!("helm exited with {status}")
                } else {
                    format!("helm said: {}", outside_text(said.trim()))
                }));
            }
            Ok(Err(e)) => format!("helm stopped: {}", e.to_string().replace("kubectl", "helm")),
            Err(_) => format!(
                "helm did not finish within {} seconds",
                HELM_TIMEOUT.as_secs()
            ),
        };
        crate::cluster_deck_cli::stop_and_wait(&mut child).await;
        Err(HelmError::Failed(why))
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| HelmError::Failed(format!("helm could not be started: {e}")))?
        .block_on(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster_deck_cli::Line;

    fn line(state: PieceState, title: &'static str) -> Line {
        Line {
            state,
            title,
            message: "m".into(),
            remedy: None,
        }
    }

    #[test]
    fn the_button_follows_helm_and_an_unread_substrate_version() {
        let helm = ToolState::Found {
            version: "v3.16.2".into(),
        };
        assert_eq!(install_button(None, &helm), InstallButton::Install);
        let unread = Report {
            lines: vec![
                line(PieceState::Pass, "Cluster"),
                line(PieceState::Warn, "Substrate"),
            ],
        };
        assert_eq!(
            install_button(Some(&unread), &helm),
            InstallButton::InstallAnyway
        );
        assert!(InstallButton::InstallAnyway.accepts_unread_substrate());
        // Without helm, an unread version still takes the acknowledgement:
        // the route and the acknowledgement are two answers, not one.
        let anyway = install_button(Some(&unread), &ToolState::Missing);
        assert_eq!(anyway, InstallButton::ShowCommandAnyway);
        assert_eq!(anyway.route(), Route::ShowCommand);
        assert!(anyway.accepts_unread_substrate());
        assert_eq!(
            install_button(None, &ToolState::Missing),
            InstallButton::ShowCommand
        );
        assert!(!InstallButton::ShowCommand.accepts_unread_substrate());
        assert_eq!(InstallButton::ShowCommand.route(), Route::ShowCommand);
        let other_warn = Report {
            lines: vec![line(PieceState::Warn, "Credentials")],
        };
        assert_eq!(
            install_button(Some(&other_warn), &helm),
            InstallButton::Install
        );
        assert_eq!(InstallButton::InstallAnyway.label(), "Install anyway");
        assert_eq!(
            InstallButton::ShowCommand.label(),
            "Prepare and show the command"
        );
        assert_eq!(
            InstallButton::ShowCommandAnyway.label(),
            "Prepare and show the command anyway"
        );
    }

    /// No helm and an unread Substrate version: the request the button makes
    /// carries the acknowledgement, and the refusal without one names the
    /// button this route has.
    #[test]
    fn no_helm_and_an_unread_version_is_not_a_dead_end() {
        let request = InstallRequest::new(SetupForm::default(), InstallButton::ShowCommandAnyway);
        assert_eq!(request.route, Route::ShowCommand);
        assert!(request.allow_unknown_substrate_version);
        assert!(
            unread_refusal(Route::ShowCommand).contains("Prepare and show the command anyway"),
            "{}",
            unread_refusal(Route::ShowCommand)
        );
        assert!(
            unread_refusal(Route::Helm).contains("Install anyway"),
            "{}",
            unread_refusal(Route::Helm)
        );
    }

    /// What Prepare and show the command writes, said before it runs: where
    /// in the cluster, and the file on this computer.
    #[test]
    fn the_show_command_route_says_what_it_writes_and_where() {
        let form = SetupForm {
            context: "kind-dot".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
            ..SetupForm::default()
        };
        let file = Path::new("/home/u/.config/dot-agent-deck/cluster-values/v.yaml");
        let lines = show_command_writes(&form, file);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains("kind-dot"), "{lines:?}");
        assert!(lines[0].contains("namespace team-a"), "{lines:?}");
        assert!(lines[0].contains("ate.dev/api-access=true"), "{lines:?}");
        assert!(
            lines[1].contains("team-a") && lines[1].contains("Secrets"),
            "{lines:?}"
        );
        assert!(lines[2].contains(&file.display().to_string()), "{lines:?}");
    }

    fn form(kubeconfig: &str, context: &str) -> SetupForm {
        SetupForm {
            kubeconfig: kubeconfig.into(),
            context: context.into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
            ..SetupForm::default()
        }
    }

    const REMOTES: &str = "/home/u/.config/dot-agent-deck/remotes.toml";

    #[test]
    fn the_values_file_sits_beside_the_remotes_file_named_for_the_deck() {
        let path = values_file_for(
            Path::new(REMOTES),
            &form("/home/u/.kube/a", "arn:aws:eks:eu-west-1:1:cluster/team"),
        );
        assert_eq!(
            path.parent(),
            Some(Path::new("/home/u/.config/dot-agent-deck/cluster-values"))
        );
        let name = path.file_name().unwrap().to_str().unwrap();
        let hash = name
            .strip_prefix("team-a.team-deck.")
            .and_then(|rest| rest.strip_suffix(".yaml"))
            .unwrap_or_else(|| panic!("{name}"));
        assert_eq!(hash.len(), 16, "{name}");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
        // The same deck, asked again, keeps its file.
        assert_eq!(
            path,
            values_file_for(
                Path::new(REMOTES),
                &form("/home/u/.kube/a", "arn:aws:eks:eu-west-1:1:cluster/team")
            )
        );
    }

    /// The kubeconfig in a values file's identity is the one kubectl reads:
    /// a relative `KUBECONFIG` (a list, split as kubectl splits it) or field
    /// names a different file from each working directory.
    #[test]
    fn a_relative_kubeconfig_is_resolved_before_it_names_a_values_file() {
        // Built with the platform's own separators and roots, so the test
        // reads the same on Windows.
        let root = if cfg!(windows) {
            std::path::PathBuf::from(r"C:\")
        } else {
            std::path::PathBuf::from("/")
        };
        let home = root.join("home").join("dev");
        let (a, b) = (root.join("work").join("one"), root.join("work").join("two"));
        let (a, b) = (a.as_path(), b.as_path());
        let relative = Path::new("kube").join("config");
        let admin = root.join("etc").join("k8s").join("admin.conf");
        let env = |v: &Path| Some(v.as_os_str().to_os_string());
        let id = |explicit: Option<&Path>, value: Option<std::ffi::OsString>, cwd: &Path| {
            kubeconfig_identity(explicit, value, cwd, &home)
        };
        assert_ne!(id(None, env(&relative), a), id(None, env(&relative), b));
        let list = std::env::join_paths([relative.as_path(), admin.as_path()]).unwrap();
        let listed = id(None, Some(list.clone()), a);
        assert!(
            listed.contains(&a.join(&relative).display().to_string()),
            "{listed}"
        );
        assert!(listed.contains(&admin.display().to_string()), "{listed}");
        assert_ne!(listed, id(None, Some(list), b));
        assert_ne!(id(Some(&relative), None, a), id(Some(&relative), None, b));
        // The same file, however it is reached, is one identity.
        assert_eq!(
            id(None, env(&relative), a),
            id(None, env(&a.join(&relative)), b)
        );
        // An empty or missing KUBECONFIG is kubectl's own default.
        assert_eq!(id(None, env(Path::new("")), a), id(None, None, b));
        assert_eq!(
            id(None, None, a),
            home.join(".kube").join("config").display().to_string()
        );
    }

    /// Decks in different targets get different values files: not two
    /// kubeconfigs that name their contexts alike, nor contexts that differ
    /// only in punctuation or past their sixtieth character.
    #[test]
    fn decks_in_different_clusters_get_different_values_files() {
        let long = "x".repeat(70);
        for (a, b) in [
            (
                form("/home/u/.kube/a", "prod"),
                form("/home/u/.kube/b", "prod"),
            ),
            (form("", "prod"), form("/home/u/.kube/b", "prod")),
            (form("/k", "a.b"), form("/k", "a_b")),
            (form("/k", "a:b"), form("/k", "a/b")),
            (
                form("/k", &format!("{long}1")),
                form("/k", &format!("{long}2")),
            ),
        ] {
            assert_ne!(
                values_file_for(Path::new(REMOTES), &a),
                values_file_for(Path::new(REMOTES), &b),
                "{a:?} and {b:?}"
            );
        }
    }

    /// The values file that was written cannot be read back: the person is
    /// told so and why, never shown an empty file, and a part of its path
    /// that looks like a credential is hidden.
    #[test]
    fn a_values_file_that_cannot_be_read_is_an_error_not_an_empty_file() {
        const TOKEN: &str = "glpat-aaaaaaaaaaaaaaaaaaaa";
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("v.yaml");
        std::fs::write(&file, "deck:\n").unwrap();
        let read = |path: &Path| std::fs::read_to_string(path);
        assert_eq!(written_values(&file, &read).unwrap(), "deck:\n");
        std::fs::remove_file(&file).unwrap();
        let why = written_values(&file, &read).unwrap_err();
        assert!(
            why.contains("v.yaml") && why.contains("could not be read back"),
            "{why}"
        );
        let why = written_values(&dir.path().join(TOKEN).join("v.yaml"), &read).unwrap_err();
        assert!(!why.contains("glpat-"), "{why}");
    }

    /// A pretend cluster for the whole install: stand-ins for `kubectl` and
    /// `helm` in a folder that comes first on `PATH`, answering from files
    /// there. `calls` records what `helm` was asked.
    #[cfg(unix)]
    struct Pretend(tempfile::TempDir);

    #[cfg(unix)]
    impl Pretend {
        const KUBECTL: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
case " $* " in
  *" auth can-i "*) echo yes ;;
  *" version "*) echo '{"serverVersion":{"gitVersion":"v1.36.1"}}' ;;
  *" get clustertrustbundles "*) echo servicedns.podcert.ate.dev/identity ;;
  *" get deployment ate-api-server "*) echo 'ghcr.io/agent-substrate/ateapi:v1.0.1@sha256:0123' ;;
  *" get namespace "*) echo 'team-a|true' ;;
  *" get storageclasses "*) echo '{"items":[{"metadata":{"name":"standard","annotations":{"storageclass.kubernetes.io/is-default-class":"true"}}}]}' ;;
  *" get workerpools.ate.dev "*) echo '{"items":[]}' ;;
  *" get secrets "*" owner=helm,"*) cat "$dir/releases" 2>/dev/null ;;
  *" get secrets,statefulsets "*) cat "$dir/id" 2>/dev/null ;;
  *" get secrets "*) cat "$dir/keys" 2>/dev/null ;;
  *" get statefulset "*) cat "$dir/set" 2>/dev/null ;;
  *" create --filename=- "*) cat > /dev/null ;;
esac
exit 0
"#;

        const HELM: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
echo "$1 $2" >> "$dir/calls"
case "$1 $2" in
  "get metadata") cat "$dir/metadata" ;;
  "get manifest") cat "$dir/manifest" ;;
  "install "*)
    if [ -e "$dir/install.err" ]; then cat "$dir/install.err" >&2; exit 1; fi ;;
  "upgrade "*) ;;
  *) echo "the stand-in helm refuses: $*" >&2; exit 3 ;;
esac
"#;

        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = tempfile::tempdir().unwrap();
            for (name, script) in [("kubectl", Self::KUBECTL), ("helm", Self::HELM)] {
                let path = dir.path().join(name);
                crate::test_isolation::write_script(&path, script).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let mut path = std::ffi::OsString::from(dir.path());
            path.push(":");
            path.push(std::env::var_os("PATH").unwrap_or_default());
            // SAFETY: nextest runs each test in a process of its own.
            unsafe {
                std::env::set_var(
                    crate::cluster_link::kubectl::KUBECTL_ENV,
                    dir.path().join("kubectl"),
                );
                std::env::set_var("PATH", path);
            }
            Self(dir)
        }

        /// `team-deck` was prepared as deck `k7m2q4xa`, and Helm holds a
        /// release of its name, `status`, of `chart`.
        fn with_release(chart: &str, status: &str) -> Self {
            let cluster = Self::new();
            cluster.set("id", "k7m2q4xa\n");
            cluster.set(
                "keys",
                "dot-agent-deck-k7m2q4xa-link-server\ndot-agent-deck-k7m2q4xa-link-client\n",
            );
            cluster.set(
                "releases",
                r#"{"items":[{"metadata":{"name":"sh.helm.release.v1.team-deck.v1"}}]}"#,
            );
            cluster.set(
                "metadata",
                &serde_json::json!({"chart": chart, "status": status}).to_string(),
            );
            cluster.set("manifest", "kind: StatefulSet\nmetadata:\n  name: dot-agent-deck-k7m2q4xa\n  labels:\n    deck.devopstoolkit.ai/id: \"k7m2q4xa\"\n");
            cluster
        }

        fn set(&self, name: &str, content: &str) {
            std::fs::write(self.0.path().join(name), content).unwrap();
        }

        fn request(&self, route: Route) -> InstallRequest {
            InstallRequest {
                form: SetupForm {
                    context: "kind-dot".into(),
                    namespace: "team-a".into(),
                    name: "team-deck".into(),
                    cpu: "2".into(),
                    memory: "8Gi".into(),
                    ..SetupForm::default()
                },
                route,
                allow_unknown_substrate_version: false,
                values_file: self.0.path().join("v.yaml"),
                remotes: self.0.path().join("remotes.toml"),
                start_timeout: Duration::from_millis(100),
            }
        }

        /// Run the install: the step it failed at, why, and the `helm`
        /// commands that change something, in order. The pretend deck never
        /// starts, so an install that went through fails at that step.
        fn install(&self) -> (Step, String, Vec<String>) {
            let mut seen = Vec::new();
            let why = install(&self.request(Route::Helm), &mut |p| seen.push(p)).unwrap_err();
            let last = seen.last().unwrap();
            assert!(matches!(last.update, StepUpdate::Failed(_)), "{last:?}");
            let calls = std::fs::read_to_string(self.0.path().join("calls")).unwrap_or_default();
            let changes = calls
                .lines()
                .filter_map(|call| call.split(' ').next())
                .filter(|verb| *verb != "get")
                .map(str::to_string)
                .collect();
            (last.step, why, changes)
        }
    }

    /// The command that installs the deck reads the values file, so one that
    /// was written and cannot be read back fails Prepare and shows no command.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_values_file_fails_prepare_and_shows_no_command() {
        let cluster = Pretend::new();
        let request = cluster.request(Route::ShowCommand);
        let shown = install_reading(&request, &|path| std::fs::read_to_string(path), &mut |_| ());
        assert!(matches!(shown, Ok(Outcome::ShowCommand(_))), "{shown:?}");
        let mut seen = Vec::new();
        let why = install_reading(
            &request,
            &|_| Err(std::io::ErrorKind::PermissionDenied.into()),
            &mut |p| seen.push(p),
        )
        .unwrap_err();
        assert!(
            why.contains("could not be read back") && !why.contains("helm upgrade"),
            "{why}"
        );
        let last = seen.last().unwrap();
        assert!(
            last.step == Step::Prepare && matches!(last.update, StepUpdate::Failed(_)),
            "{last:?}"
        );
    }

    /// A name nothing holds is installed, never upgraded, also after a
    /// `prepare` alone; this deck's own failed install is upgraded in place.
    #[cfg(unix)]
    #[test]
    fn a_free_name_is_installed_and_a_failed_install_is_upgraded() {
        let free = Pretend::new();
        let (step, why, changes) = free.install();
        assert_eq!(step, Step::Start, "{why}");
        assert_eq!(changes, ["install"]);

        let prepared = Pretend::with_release("dot-agent-deck", "failed");
        std::fs::remove_file(prepared.0.path().join("releases")).unwrap();
        let (step, why, changes) = prepared.install();
        assert_eq!(step, Step::Start, "{why}");
        assert_eq!(changes, ["install"]);

        let failed = Pretend::with_release("dot-agent-deck", "failed");
        let (step, why, changes) = failed.install();
        assert_eq!(step, Step::Start, "{why}");
        assert_eq!(changes, ["upgrade"]);
    }

    /// A name Helm says is taken when the install runs is told in our words,
    /// as Helm 3.20 and Helm 4.3 each say it.
    #[cfg(unix)]
    #[test]
    fn a_name_taken_when_the_install_runs_is_refused() {
        for said in [
            "Error: INSTALLATION FAILED: cannot re-use a name that is still in use\n",
            "Error: INSTALLATION FAILED: release name check failed: cannot reuse a name that is still in use\n",
        ] {
            let taken = Pretend::new();
            taken.set("install.err", said);
            let (step, why, changes) = taken.install();
            assert_eq!(step, Step::Helm, "{why}");
            assert_eq!(changes, ["install"]);
            assert_eq!(
                why,
                "namespace team-a has a Helm release named team-deck that the check did not find, so nothing was installed. Choose another name for this deck, or run the check again."
            );
        }
    }

    /// An install never changes a release that something may still be
    /// changing, or another app's, whatever its status: it stops at the check
    /// with what to do.
    #[cfg(unix)]
    #[test]
    fn an_install_leaves_unfinished_and_other_releases_alone() {
        for status in [
            "pending-install",
            "pending-upgrade",
            "pending-rollback",
            "uninstalling",
        ] {
            for (chart, said) in [
                ("dot-agent-deck", "clear it with helm uninstall team-deck"),
                ("shop", "choose another name"),
            ] {
                let cluster = Pretend::with_release(chart, status);
                let (step, why, changes) = cluster.install();
                assert_eq!(step, Step::Check, "{chart} {status}: {why}");
                assert!(why.contains(said), "{chart} {status}: {why}");
                assert_eq!(changes, [""; 0], "{chart} {status}");
                assert!(!cluster.0.path().join("v.yaml").exists());
            }
        }
    }

    #[test]
    fn a_refused_field_stops_the_install_at_the_check_without_running_anything() {
        let token = "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q";
        let request = InstallRequest {
            form: SetupForm {
                context: "kind-dot".into(),
                name: token.into(),
                cpu: "2".into(),
                memory: "8Gi".into(),
                ..SetupForm::default()
            },
            route: Route::Helm,
            allow_unknown_substrate_version: false,
            values_file: "/nonexistent/v.yaml".into(),
            remotes: "/nonexistent/remotes.toml".into(),
            start_timeout: Duration::from_secs(1),
        };
        let mut seen = Vec::new();
        let why = install(&request, &mut |p| seen.push(p)).unwrap_err();
        assert!(why.starts_with("Deck name: "), "{why}");
        assert!(!why.contains(token));
        assert_eq!(
            seen,
            vec![
                Progress {
                    step: Step::Check,
                    update: StepUpdate::Running
                },
                Progress {
                    step: Step::Check,
                    update: StepUpdate::Failed(why.clone())
                },
            ]
        );
    }
}

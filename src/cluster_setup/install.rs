//! **Install** on the settings screen: the cluster commands the setup agent
//! runs, run one step at a time, each reported as a line of progress.
//!
//! 1. **Check** the cluster (`cluster-deck check`); a failed line stops here.
//! 2. **Prepare** the namespace, the deck's keys and its values file
//!    (`cluster-deck prepare`).
//! 3. **Install** the chart with `helm upgrade --install`, or, on the
//!    **Show the command** route, stop and give the command and the values
//!    file to run or commit.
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

/// How long `helm upgrade --install` may take; it does not wait for the pod.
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

/// The settings screen's main button, by what the check found and whether
/// `helm` can run here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallButton {
    Install,
    /// The check's only objection is that Substrate's version could not be
    /// read; pressing it accepts that.
    InstallAnyway,
    /// No usable `helm` here.
    ShowCommand,
}

impl InstallButton {
    /// Its words, in both clients.
    pub fn label(self) -> &'static str {
        match self {
            InstallButton::Install => "Install",
            InstallButton::InstallAnyway => "Install anyway",
            InstallButton::ShowCommand => "Show the command",
        }
    }

    /// The route it takes.
    pub fn route(self) -> Route {
        match self {
            InstallButton::ShowCommand => Route::ShowCommand,
            InstallButton::Install | InstallButton::InstallAnyway => Route::Helm,
        }
    }

    /// Whether pressing it accepts an unread Substrate version.
    pub fn accepts_unread_substrate(self) -> bool {
        self == InstallButton::InstallAnyway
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
    if !helm.usable() {
        return InstallButton::ShowCommand;
    }
    match report {
        Some(report) if substrate_unread(report) => InstallButton::InstallAnyway,
        _ => InstallButton::Install,
    }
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
/// own beside the remotes file, named for its namespace, name and context.
/// It holds no secret; the keys are in the cluster's Secrets.
pub fn values_file_for(remotes: &Path, form: &SetupForm) -> PathBuf {
    let plain = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(60)
            .collect()
    };
    let target = form.target();
    remotes.with_file_name("cluster-values").join(format!(
        "{}.{}.{}.yaml",
        plain(&target.namespace),
        plain(&target.name),
        plain(&target.context)
    ))
}

/// What **Show the command** gives: the command, the values file and what
/// follows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownCommand {
    /// `helm upgrade --install …`, naming its context.
    pub helm: String,
    pub values_file: PathBuf,
    /// The values file's text, to commit where a GitOps tool reads it.
    pub values: String,
    /// The command that adds the deck here once it runs.
    pub add: String,
    /// The command that prints the Substrate owner's step.
    pub owner: String,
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
    if substrate_unread(&checked) {
        return fail(
            &mut report,
            Step::Check,
            "Substrate's version could not be read: press Install anyway to install all the same"
                .into(),
        );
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
            format!("the folder {} could not be made: {e}", dir.display()),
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
        let values = std::fs::read_to_string(&request.values_file).unwrap_or_default();
        return Ok(Outcome::ShowCommand(ShownCommand {
            helm: prepared.helm,
            values_file: request.values_file.clone(),
            values,
            add: target.add_command(),
            owner: prepared.owner,
        }));
    }
    report(Step::Helm, StepUpdate::Running);
    match run_helm(&prepared.helm_args) {
        Ok(()) => report(
            Step::Helm,
            StepUpdate::Done(format!(
                "release {} installed in namespace {}",
                target.name, target.namespace
            )),
        ),
        Err(why) => return fail(&mut report, Step::Helm, why),
    }

    // 4. Start.
    report(Step::Start, StepUpdate::Running);
    let started = wait_started(&target, request.start_timeout, &mut |note| {
        report(Step::Start, StepUpdate::Note(note))
    });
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
                    "added as {}: dot-agent-deck connect {} opens it",
                    crate::deck_list::shown_field(&entry.name),
                    entry.name
                )),
            );
            Ok(Outcome::Added(entry))
        }
        Err(why) => fail(&mut report, Step::Add, why),
    }
}

/// Wait until the deck of `target` runs as the chart made it, within
/// `timeout`: each new reason it does not yet goes to `note`. PRD #2662 M9e:
/// an upgrade and a changed credentials list wait the same way.
pub(crate) fn wait_started(
    target: &crate::cluster_deck_cli::Target,
    timeout: Duration,
    note: &mut dyn FnMut(String),
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut last_note = String::new();
    loop {
        let found = verify::run(target);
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
    run_helm_with(&Tool::Helm.program(), args)
}

/// [`run_helm`] with `program` for `helm` (PRD #2662 M9e: a test's stand-in).
pub(crate) fn run_helm_with(program: &std::ffi::OsStr, args: &[String]) -> Result<(), String> {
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
                    "helm was not found: install it, or use Show the command".to_string()
                }
                _ => format!("helm could not be started: {e}"),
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
            Ok(Ok((_, _, status))) if status.success() => return Ok(()),
            Ok(Ok((_, stderr, status))) => {
                let said = String::from_utf8_lossy(&stderr);
                return Err(if said.trim().is_empty() {
                    format!("helm exited with {status}")
                } else {
                    format!("helm said: {}", outside_text(said.trim()))
                });
            }
            Ok(Err(e)) => format!("helm stopped: {}", e.to_string().replace("kubectl", "helm")),
            Err(_) => format!(
                "helm did not finish within {} seconds",
                HELM_TIMEOUT.as_secs()
            ),
        };
        crate::cluster_deck_cli::stop_and_wait(&mut child).await;
        Err(why)
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("helm could not be started: {e}"))?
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
        assert_eq!(
            install_button(Some(&unread), &ToolState::Missing),
            InstallButton::ShowCommand
        );
        assert_eq!(InstallButton::ShowCommand.route(), Route::ShowCommand);
        let other_warn = Report {
            lines: vec![line(PieceState::Warn, "Credentials")],
        };
        assert_eq!(
            install_button(Some(&other_warn), &helm),
            InstallButton::Install
        );
        assert_eq!(InstallButton::InstallAnyway.label(), "Install anyway");
        assert_eq!(InstallButton::ShowCommand.label(), "Show the command");
    }

    #[test]
    fn the_values_file_sits_beside_the_remotes_file_named_for_the_deck() {
        let form = SetupForm {
            context: "arn:aws:eks:eu-west-1:1:cluster/team".into(),
            namespace: "team-a".into(),
            name: "team-deck".into(),
            ..SetupForm::default()
        };
        let path = values_file_for(
            Path::new("/home/u/.config/dot-agent-deck/remotes.toml"),
            &form,
        );
        assert_eq!(
            path,
            Path::new(
                "/home/u/.config/dot-agent-deck/cluster-values/team-a.team-deck.arn_aws_eks_eu-west-1_1_cluster_team.yaml"
            )
        );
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

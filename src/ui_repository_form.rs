//! PRD #2662 M9a, M9f: New agent on a deck in a cluster (`Ctrl+N`). Such a
//! deck starts an agent, or a team, from a git repository, so this stands
//! where the directory picker and the Mode row are on a deck on a machine: a
//! form, the deck reading the repository, and a review of what would run,
//! where **Start** approves what is shown. A start an agent asked for opens
//! in the same review ([`open_waiting`]). The desktop's asks the same things
//! with the same words (CLAUDE.md rule 22).

use std::cell::Cell;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use unicode_width::UnicodeWidthStr as _;

use super::*;
use crate::daemon_client::{ClientError, DaemonClient, GatedQuery};
use crate::daemon_protocol::{TrustRequest, TrustRequestList};
use crate::embedded_pane::DaemonLink;
use crate::project_config::{BranchPatterns, OrchestrationRoleConfig};
use crate::substrate::repository::{
    PreparedRepositoryStart, READING_CLIENT_LIMIT, RepositoryAnswer, RepositorySource,
    RepositoryStart, RepositoryTrust, ResolvedRepository, StartAgain,
};
use crate::substrate::repository_review::{self as words, Mark, Review};
use crate::substrate::settings::{SizeSettings, SubstrateSettingsView};
use crate::substrate::sizes;

/// How long opening the form waits for the deck's sizes: the key press waits
/// on it. Without them the form still opens, naming no number.
const SIZES_TIMEOUT: Duration = Duration::from_millis(500);

/// How long **Start again** waits for what the failed start was given: the key
/// press waits on it.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// How long any other answer is waited for.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

const NO_REPOSITORY: &str =
    "Give the repository to clone, such as https://github.com/acme/widgets.";
const NO_COMMAND: &str = "Give the command that starts the agent, such as claude.";
const NO_DECK: &str = "this TUI is not attached to a deck";

/// Why nothing in the review is approved yet, on its key row.
pub const READ_ON: &str = "Read it to the end first (↓)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Repository,
    Branch,
    Subdirectory,
    /// One agent, or a team.
    Start,
    Cpu,
    Memory,
    Image,
    Name,
    Command,
    Task,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Field::Repository => "Repository",
            Field::Branch => "Branch",
            Field::Subdirectory => "Subdirectory",
            Field::Start => "Start",
            Field::Cpu => "CPU",
            Field::Memory => "Memory",
            Field::Image => "Image",
            Field::Name => "Name",
            Field::Command => "Command",
            Field::Task => "Task",
        }
    }
}

const FOR_AN_AGENT: &[Field] = &[
    Field::Repository,
    Field::Branch,
    Field::Subdirectory,
    Field::Start,
    Field::Cpu,
    Field::Memory,
    Field::Image,
    Field::Name,
    Field::Command,
];

const FOR_A_TEAM: &[Field] = &[
    Field::Repository,
    Field::Branch,
    Field::Subdirectory,
    Field::Start,
    Field::Cpu,
    Field::Memory,
    Field::Image,
    Field::Name,
    Field::Task,
];

/// What a key or a click asks of the form or of the review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Focus(Field),
    /// The next of what can start, or the one before.
    Switch(isize),
    /// Read the repository.
    Review,
    /// The review's next team, or the one before.
    Team(isize),
    Scroll(isize),
    /// Approve what is shown, and start it unless an agent asked for it.
    Start,
    Revoke,
    /// Open the names of the team's branches, and go to one of the two, use
    /// what is typed, or leave them as they were.
    Advanced,
    Pattern(usize),
    UseBranches,
    /// Refuse what an agent asked for.
    Deny,
    /// One step back: to the form, or out of it.
    Cancel,
}

/// What the deck answered.
enum Answer {
    Read(Result<ResolvedRepository, String>),
    Prepared(Result<RepositoryAnswer, String>),
    /// A start an agent asked for, once the person's approval of it was sent.
    Approved(Result<ResolvedRepository, String>),
    Revoked(Result<bool, String>),
    Denied(Result<(), String>),
}

enum Step {
    Form,
    Reading {
        since: Instant,
    },
    Review(Box<Reviewing>),
    /// The start was sent: it comes back to the form when it is refused.
    Sent,
}

struct Reviewing {
    of: ResolvedRepository,
    /// Which of `of.starts` is shown.
    at: usize,
    scroll: usize,
    max_scroll: Cell<usize>,
    /// Whether the end of the text was on the screen: nothing is approved
    /// before.
    read: Cell<bool>,
    /// Since when it takes no answer for
    /// [`crate::trust_prompt::REQUEST_KEYS_ARM`]: from when it, or the team
    /// it shows, was first drawn, or the last key or click it ignored.
    drawn: Cell<Option<Instant>>,
    /// The names of the team's branches while they are changed.
    advanced: Option<Naming>,
    /// What is under way.
    busy: Option<&'static str>,
    /// What the last press ended with; `true` for a failure.
    said: Option<(String, bool)>,
}

/// **Advanced** in the review: how this start names its branches.
struct Naming {
    /// The base branch's pattern and the workers'.
    values: [String; 2],
    focused: usize,
    /// Why they cannot be used.
    refusal: Option<String>,
}

impl Naming {
    const LABELS: [&'static str; 2] = [words::BASE_BRANCH, words::WORKER_BRANCHES];

    fn focused_mut(&mut self) -> &mut String {
        &mut self.values[self.focused]
    }

    fn handle_key(&mut self, key: KeyEvent) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter if self.focused == 1 => {
                return Action::Repository(Press::UseBranches);
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down | KeyCode::Enter => {
                self.focused = 1 - self.focused;
            }
            KeyCode::Char('u') if ctrl => self.focused_mut().clear(),
            KeyCode::Backspace => {
                self.focused_mut().pop();
            }
            KeyCode::Char(c) if !ctrl => self.focused_mut().push(c),
            _ => {}
        }
        Action::Continue
    }
}

impl Reviewing {
    fn new(of: ResolvedRepository) -> Self {
        let at = of.starts.iter().position(|s| s.default).unwrap_or(0);
        Self {
            of,
            at,
            scroll: 0,
            max_scroll: Cell::new(0),
            read: Cell::new(false),
            drawn: Cell::new(None),
            advanced: None,
            busy: None,
            said: None,
        }
    }

    fn start(&self) -> Option<&RepositoryStart> {
        self.of.starts.get(self.at)
    }

    fn show(&mut self, at: usize) {
        self.at = at;
        self.scroll = 0;
        self.read.set(false);
        self.drawn.set(None);
        self.said = None;
    }

    /// Whether the start shown is one the deck trusts: starting it approves
    /// nothing.
    fn is_trusted(&self) -> bool {
        self.start().is_some_and(is_trusted)
    }

    /// Whether nothing is approved that was not on the screen.
    fn was_read(&self) -> bool {
        self.read.get() || self.is_trusted()
    }

    /// Whether it takes an answer yet. A key or a click it ignores starts the
    /// wait again, as in the trust prompt.
    fn takes_answers(&self) -> bool {
        let Some(since) = self.drawn.get() else {
            return false;
        };
        let armed = since.elapsed() >= crate::trust_prompt::REQUEST_KEYS_ARM;
        if !armed {
            self.drawn.set(Some(Instant::now()));
        }
        armed
    }
}

fn is_trusted(start: &RepositoryStart) -> bool {
    matches!(start.trust, RepositoryTrust::Trusted { .. })
}

/// What the form starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Starts {
    Agent,
    Team,
    Dispatcher,
}

impl Starts {
    const ALL: [Starts; 3] = [Starts::Agent, Starts::Team, Starts::Dispatcher];

    fn words(self) -> &'static str {
        match self {
            Starts::Agent => "one agent  (←/→: a team, a dispatcher)",
            Starts::Team => "a team from the repository  (←/→: a dispatcher)",
            Starts::Dispatcher => "a dispatcher, which starts work you ask it to  (←/→)",
        }
    }
}

/// PRD #2662 M9h: a start that is made again, and what of it the form has no field
/// for.
struct Again {
    agent: String,
    team: Option<String>,
    branches: Option<BranchPatterns>,
    /// PRD #2662 M9i: for an agent that was stopped at its memory limit.
    stopped: Option<String>,
}

impl Again {
    /// The review opens on the same team, its branches named as they were.
    fn open_on(&self, review: &mut Reviewing) {
        let mut teams = review.of.starts.iter();
        let same = teams.position(|start| start.orchestration == self.team);
        let Some(at) = same else { return };
        review.at = at;
        if let Some(named) = &self.branches
            && let Ok(start) = words::with_branches(&review.of.starts[at], &named.base, &named.role)
        {
            review.of.starts[at] = start;
        }
    }
}

/// The form while it is open, and while the start it sent is under way: a
/// refused start comes back to it ([`refused`]).
pub(super) struct RepositoryForm {
    /// What is typed, by [`Field`].
    values: [String; 10],
    starts: Starts,
    /// The deck's own CPU, memory and image, when it answered.
    sizes: [Option<String>; 3],
    focused: Field,
    /// Why nothing was started.
    refusal: Option<String>,
    step: Step,
    /// The start an agent asked for, when this is its review.
    waiting: Option<TrustRequest>,
    /// The failed start that this one is made in place of.
    again: Option<Again>,
    link: Option<DaemonLink>,
    tx: mpsc::Sender<Answer>,
    rx: mpsc::Receiver<Answer>,
}

impl RepositoryForm {
    fn new(command: String, settings: Option<&SubstrateSettingsView>) -> Self {
        let size = |key: &str| settings?.entry(key)?.value.clone();
        // The setting, or what the deck was installed with.
        let image = size("image").or_else(|| size("agent_image"));
        let image = image.map(|image| sizes::short_image(&image));
        let (tx, rx) = mpsc::channel();
        let mut form = Self {
            values: Default::default(),
            starts: Starts::Agent,
            sizes: [size("size.cpu"), size("size.memory"), image],
            focused: Field::Repository,
            refusal: None,
            step: Step::Form,
            waiting: None,
            again: None,
            link: None,
            tx,
            rx,
        };
        *form.value_mut(Field::Command) = command;
        form
    }

    fn team(&self) -> bool {
        self.starts == Starts::Team
    }

    /// Fill it in with what `agent`, which is started again, was given.
    fn fill(&mut self, agent: String, was: StartAgain) {
        self.starts = match (&was.orchestration, was.dispatcher) {
            (Some(_), _) => Starts::Team,
            (None, true) => Starts::Dispatcher,
            (None, false) => Starts::Agent,
        };
        let stopped = was.stopped_note();
        let size = was.size.unwrap_or_default();
        for (field, value) in [
            (Field::Repository, Some(was.repository.url)),
            (Field::Branch, was.repository.branch),
            (Field::Subdirectory, was.repository.subdirectory),
            (Field::Cpu, size.cpu),
            (Field::Memory, size.memory),
            (Field::Image, size.image),
            (Field::Name, was.name),
            (Field::Command, was.command),
            (Field::Task, was.task),
        ] {
            *self.value_mut(field) = value.unwrap_or_default();
        }
        self.again = Some(Again {
            agent,
            team: was.orchestration,
            branches: was.branches,
            stopped,
        });
        // The keyboard on the last field, where Enter reviews.
        self.focused = *self.fields().last().unwrap_or(&Field::Repository);
    }

    fn fields(&self) -> &'static [Field] {
        if self.team() {
            FOR_A_TEAM
        } else {
            FOR_AN_AGENT
        }
    }

    /// The field `by` places on from the focused one, around the ends.
    fn moved(&self, by: usize) -> Field {
        let fields = self.fields();
        let at = fields.iter().position(|f| *f == self.focused);
        fields[(at.unwrap_or(0) + by) % fields.len()]
    }

    fn value(&self, field: Field) -> &str {
        &self.values[field as usize]
    }

    fn value_mut(&mut self, field: Field) -> &mut String {
        &mut self.values[field as usize]
    }

    fn given(&self, field: Field) -> Option<String> {
        let value = self.value(field).trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    /// What stands in `field` beside what is typed there: what an empty one
    /// means, and where a size comes from.
    fn note(&self, field: Field) -> String {
        let typed = self.given(field).is_some();
        let deck = |size: &Option<String>| {
            let default = match size {
                Some(size) => format!("{size}, the deck's default"),
                None => "the deck's default".to_string(),
            };
            match self.team() {
                true => format!("each agent: the project file's, or {default}"),
                false => default,
            }
        };
        match field {
            Field::Start => self.starts.words().to_string(),
            Field::Cpu | Field::Memory | Field::Image if typed => match self.team() {
                true => ", for each agent".to_string(),
                false => ", set here".to_string(),
            },
            Field::Cpu => deck(&self.sizes[0]),
            Field::Memory => deck(&self.sizes[1]),
            // An image is long, so whose it is comes first, and a team's review
            // shows each in full.
            Field::Image => match &self.sizes[2] {
                Some(image) if !self.team() => format!("the deck's default: {image}"),
                _ => deck(&None),
            },
            _ if typed => String::new(),
            Field::Branch => "the repository's default branch".to_string(),
            Field::Subdirectory => "the top of the repository".to_string(),
            Field::Name if self.team() => "the team's name".to_string(),
            Field::Name => "the repository's name".to_string(),
            Field::Task => "optional: what the orchestrator is asked to do".to_string(),
            Field::Repository | Field::Command => String::new(),
        }
    }

    /// The size and image typed for the sandbox of each agent.
    fn size(&self) -> SizeSettings {
        SizeSettings {
            cpu: self.given(Field::Cpu),
            memory: self.given(Field::Memory),
            image: self.given(Field::Image),
        }
    }

    /// What is started from where, and with which command when it is one
    /// agent. What the deck takes as a repository is the deck's to say.
    fn asks_for(&self) -> Result<(RepositorySource, Option<String>), &'static str> {
        let command = match self.team() {
            true => None,
            false => Some(self.given(Field::Command).ok_or(NO_COMMAND)),
        };
        let source = RepositorySource {
            url: self.given(Field::Repository).ok_or(NO_REPOSITORY)?,
            branch: self.given(Field::Branch),
            subdirectory: self.given(Field::Subdirectory),
            ..Default::default()
        };
        Ok((source, command.transpose()?))
    }

    /// Ask the deck something off the TUI's thread, answered through `rx`.
    fn ask<F>(
        &mut self,
        limit: Duration,
        wrap: fn(Result<F, String>) -> Answer,
        question: Asking<F>,
    ) where
        F: Send + 'static,
    {
        let Some(link) = self.link.clone() else {
            let _ = self.tx.send(wrap(Err(NO_DECK.to_string())));
            return;
        };
        let tx = self.tx.clone();
        link.runtime.spawn(async move {
            let answer = match tokio::time::timeout(limit, question(link.client)).await {
                Ok(Ok(GatedQuery::Answered(answer))) => Ok(answer),
                Ok(Ok(GatedQuery::Unsupported)) => Err(words::TOO_OLD.to_string()),
                Ok(Err(ClientError::Server(why))) => Err(why),
                Ok(Err(other)) => Err(other.to_string()),
                Err(_) => Err("the deck did not answer in time".to_string()),
            };
            let _ = tx.send(wrap(answer));
        });
    }

    /// Have the deck read the repository, or say what waits.
    fn read(&mut self) {
        if let Some(request) = &self.waiting {
            let (id, digest) = (request.id, request.digest.clone());
            self.step = Step::Reading {
                since: Instant::now(),
            };
            return self.ask(
                ANSWER_TIMEOUT,
                Answer::Read,
                Box::new(move |client| {
                    Box::pin(async move { client.review_waiting_start(id, digest, None).await })
                }),
            );
        }
        let asked = self.asks_for().map_err(str::to_string);
        // Before the reading, which can take minutes.
        let asked = asked.and_then(|asked| sizes::checked(&self.size()).map(|_| asked));
        let (source, command) = match asked {
            Ok(asked) => asked,
            Err(why) => {
                self.refusal = Some(why);
                return;
            }
        };
        self.refusal = None;
        self.step = Step::Reading {
            since: Instant::now(),
        };
        self.ask(
            READING_CLIENT_LIMIT,
            Answer::Read,
            Box::new(move |client| {
                Box::pin(async move { client.resolve_repository(source, command, None).await })
            }),
        );
    }

    /// Stop waiting for what was asked: its answer finds nobody.
    fn forget(&mut self) {
        (self.tx, self.rx) = mpsc::channel();
    }

    /// Approve what is shown, unless the deck trusts it already, and have the
    /// deck prepare it when it is started here.
    fn approve(&mut self) {
        let Step::Review(review) = &mut self.step else {
            return;
        };
        let Some(start) = review.start().cloned() else {
            return;
        };
        let commit = review.of.commit.clone();
        review.said = None;
        if let Some(request) = &self.waiting {
            review.busy = Some("Approving…");
            let (id, digest) = (request.id, request.digest.clone());
            return self.ask(
                ANSWER_TIMEOUT,
                Answer::Approved,
                Box::new(move |client| {
                    Box::pin(async move {
                        let seen = Some(start.revision);
                        client.review_waiting_start(id, digest, seen).await
                    })
                }),
            );
        }
        review.busy = Some("Starting…");
        let Ok((source, command)) = self.asks_for() else {
            return;
        };
        let task = self.given(Field::Task).filter(|_| self.team());
        let name = self.given(Field::Name);
        let replaces = self.again.as_ref().map(|again| again.agent.clone());
        self.ask(
            ANSWER_TIMEOUT,
            Answer::Prepared,
            Box::new(move |client| {
                Box::pin(async move {
                    let approves = !is_trusted(&start);
                    let agent = command.map(|command| (command, None));
                    client
                        .prepare_repository_start(
                            source,
                            commit,
                            &start,
                            agent,
                            task,
                            approves,
                            name,
                            replaces.as_deref(),
                        )
                        .await
                })
            }),
        );
    }

    /// The deck did not take the approval: show what it said, to be looked at
    /// from the start.
    fn look_again(&mut self, now: ResolvedRepository) {
        let mut review = Reviewing::new(now);
        review.said = Some((words::LOOK_AGAIN.to_string(), true));
        self.step = Step::Review(Box::new(review));
    }

    fn revoke(&mut self) {
        let Step::Review(review) = &mut self.step else {
            return;
        };
        review.busy = Some("Revoking…");
        let url = review.of.url.clone();
        self.ask(
            ANSWER_TIMEOUT,
            Answer::Revoked,
            Box::new(move |client| {
                Box::pin(async move { client.revoke_repository_trust(url).await })
            }),
        );
    }

    fn deny(&mut self) {
        let (Step::Review(review), Some(request)) = (&mut self.step, &self.waiting) else {
            return;
        };
        review.busy = Some("Denying…");
        let (id, digest) = (request.id, request.digest.clone());
        self.ask(
            ANSWER_TIMEOUT,
            Answer::Denied,
            Box::new(move |client| {
                Box::pin(async move {
                    Ok(match client.deny_trust_request(id, &digest).await? {
                        GatedQuery::Answered(_) => GatedQuery::Answered(()),
                        GatedQuery::Unsupported => GatedQuery::Unsupported,
                    })
                })
            }),
        );
    }

    /// The start of what the deck prepared, for the TUI to make as any other.
    fn request(&self, prepared: PreparedRepositoryStart) -> Option<NewPaneRequest> {
        let Step::Review(review) = &self.step else {
            return None;
        };
        let start = review.start()?;
        let (source, command) = self.asks_for().ok()?;
        let team = start.orchestration.is_some().then(|| team_of(start));
        let name = self.given(Field::Name).or_else(|| match team {
            Some(_) => None,
            None => source.name(),
        });
        Some(NewPaneRequest {
            dir: match team {
                Some(_) => PathBuf::from(prepared.project_dir),
                None => PathBuf::new(),
            },
            name: name.unwrap_or_default(),
            command: command.unwrap_or_default(),
            orchestration_config: team,
            seed_prompt: None,
            authoring_kind: (self.starts == Starts::Dispatcher)
                .then_some(crate::authoring_seeds::AuthoringKind::Dispatcher),
            repository: Some(RepositorySource {
                prepared: Some(prepared.prepared),
                ..source
            }),
        })
    }
}

type Asking<F> = Box<
    dyn FnOnce(
            DaemonClient,
        )
            -> std::pin::Pin<Box<dyn Future<Output = Result<GatedQuery<F>, ClientError>> + Send>>
        + Send,
>;

/// The team `start` starts, as the TUI opens a tab for one. Its commands and
/// prompts are the deck's to fill in, from the commit it prepared.
fn team_of(start: &RepositoryStart) -> OrchestrationConfig {
    let role = |role: &crate::substrate::repository::RepositoryRole| OrchestrationRoleConfig {
        name: role.name.clone(),
        command: role.command.clone(),
        agent: crate::agent_registry::ALL
            .iter()
            .find(|spec| spec.agent_type.to_string() == role.agent)
            .and_then(|spec| spec.detect_basenames.first())
            .map(|name| name.to_string()),
        start: role.start,
        description: role.description.clone(),
        prompt_template: None,
        clear: false,
        size: None,
    };
    OrchestrationConfig {
        name: start.orchestration.clone().unwrap_or_default(),
        default: start.default,
        on_demand: start.on_demand,
        branches: Default::default(),
        roles: start.roles.iter().map(role).collect(),
    }
}

/// Open the form on the attached deck.
pub(super) fn open(ui: &mut UiState) {
    let settings = ui.substrate.link.as_ref().and_then(|link| {
        let asked =
            async { tokio::time::timeout(SIZES_TIMEOUT, link.client.substrate_settings()).await };
        match link.runtime.block_on(asked) {
            Ok(Ok(GatedQuery::Answered(settings))) => Some(settings),
            _ => None,
        }
    });
    let mut form = RepositoryForm::new(form_seed_command(ui), settings.as_ref());
    form.link = ui.substrate.link.clone();
    ui.repository_form = Some(form);
    ui.mode = UiMode::RepositoryForm;
}

/// Open the form filled in with what `agent` was given, to start it again
/// (PRD #2662 M9h).
pub(super) fn open_again(ui: &mut UiState, agent: String) {
    let Some(link) = ui.substrate.link.clone() else {
        return;
    };
    let id = agent.clone();
    let asked = async { tokio::time::timeout(READ_TIMEOUT, link.client.read_start(id)).await };
    let was = match link.runtime.block_on(asked) {
        Ok(Ok(GatedQuery::Answered(was))) => was,
        Ok(Ok(GatedQuery::Unsupported)) => return say(ui, words::TOO_OLD),
        Ok(Err(ClientError::Server(why))) => return say(ui, &plain(&why)),
        Ok(Err(other)) => return say(ui, &other.to_string()),
        Err(_) => return say(ui, "the deck did not answer in time"),
    };
    open(ui);
    if let Some(form) = ui.repository_form.as_mut() {
        form.fill(agent, was);
    }
}

fn say(ui: &mut UiState, why: &str) {
    ui.status_message = Some((why.to_string(), Instant::now()));
}

/// Open the review of the oldest start from a repository that waits for a
/// person; `false` when none does.
pub(super) fn open_waiting(ui: &mut UiState, snapshot: &AppState) -> bool {
    let mut list = snapshot.trust_requests.iter().flat_map(|l| &l.requests);
    let Some(request) = list.find(|request| request.from_repository) else {
        return false;
    };
    let mut form = RepositoryForm::new(String::new(), None);
    form.waiting = Some(request.clone());
    form.link = ui.substrate.link.clone();
    form.read();
    ui.repository_form = Some(form);
    ui.mode = UiMode::RepositoryForm;
    true
}

/// Close the review of a start that no longer waits, saying so, whether it is
/// still being opened or on the screen. Not while an answer of this client's
/// is under way: it is what settled it, or says why it did not count.
pub(super) fn close_settled(ui: &mut UiState, list: &TrustRequestList) {
    let Some(form) = ui.repository_form.as_ref() else {
        return;
    };
    let Some(open) = &form.waiting else { return };
    let mut all = list.requests.iter();
    if all.any(|one| one.id == open.id && one.digest == open.digest)
        || matches!(&form.step, Step::Review(review) if review.busy.is_some())
    {
        return;
    }
    let said = words::settled(&open.orchestration);
    close(ui, Some(said));
}

/// How many starts from a repository wait for a person, but for the one whose
/// review is open.
pub(super) fn waiting(ui: &UiState, snapshot: &AppState) -> usize {
    let open = ui.repository_form.as_ref();
    let open = open.and_then(|form| form.waiting.as_ref()).map(|w| w.id);
    let list = snapshot.trust_requests.iter().flat_map(|l| &l.requests);
    list.filter(|r| r.from_repository && Some(r.id) != open)
        .count()
}

/// `why` as a person reads it.
fn plain(why: &str) -> String {
    let why = crate::daemon_client::without_refusal_labels(why);
    crate::untrusted_text::visible(&crate::untrusted_text::without_substrate_frame(why))
}

/// The deck refused the start the form sent: show it again as it was, with
/// the reason. `false` when the start was not this form's.
pub(super) fn refused(ui: &mut UiState, why: &str) -> bool {
    let Some(form) = ui.repository_form.as_mut() else {
        return false;
    };
    form.refusal = Some(plain(why));
    form.step = Step::Form;
    ui.mode = UiMode::RepositoryForm;
    true
}

fn close(ui: &mut UiState, said: Option<String>) {
    ui.repository_form = None;
    ui.mode = UiMode::Normal;
    if let Some(said) = said {
        ui.status_message = Some((said, Instant::now()));
    }
}

/// Apply the deck's answers that arrived since the last frame; the start to
/// make, once it is approved.
pub(super) fn drain(ui: &mut UiState) -> Option<Box<NewPaneRequest>> {
    while let Ok(answer) = ui.repository_form.as_ref()?.rx.try_recv() {
        let form = ui.repository_form.as_mut()?;
        match answer {
            Answer::Read(Ok(found)) => {
                // None is typed for a start that an agent asked for.
                let found = match words::all_with_size(found, &form.size()) {
                    Ok(found) => found,
                    Err(why) => {
                        form.refusal = Some(why);
                        form.step = Step::Form;
                        continue;
                    }
                };
                if found.starts.is_empty() {
                    let why = "The repository has nothing of that to start.";
                    form.refusal = Some(why.to_string());
                    form.step = Step::Form;
                } else {
                    let mut review = Reviewing::new(found);
                    if let Some(again) = &form.again {
                        again.open_on(&mut review);
                    }
                    form.step = Step::Review(Box::new(review));
                }
            }
            Answer::Read(Err(why)) => {
                form.refusal = Some(plain(&why));
                form.step = Step::Form;
            }
            Answer::Approved(Ok(now)) => {
                if !now.starts.first().is_some_and(is_trusted) {
                    form.look_again(now);
                    continue;
                }
                // The review only closes, and what an earlier message said
                // is out of date.
                close(ui, None);
                ui.status_message = None;
                return None;
            }
            Answer::Prepared(Ok(RepositoryAnswer::Asks(now))) => form.look_again(now),
            Answer::Prepared(Ok(RepositoryAnswer::Prepared(prepared))) => {
                let request = form.request(prepared)?;
                form.step = Step::Sent;
                // It was closed.
                form.again = None;
                ui.pending_last_command = record_candidate(&request.command);
                ui.mode = UiMode::Normal;
                return Some(Box::new(request));
            }
            Answer::Denied(Ok(())) => {
                let name = form.waiting.as_ref().map(|w| w.orchestration.clone());
                let said = words::denied(&name.unwrap_or_default());
                close(ui, Some(said));
                return None;
            }
            Answer::Revoked(Ok(_)) => {
                if let Step::Review(review) = &mut form.step {
                    review.busy = None;
                    for start in &mut review.of.starts {
                        start.trust = RepositoryTrust::New;
                        // The one that was just taken back; after any other,
                        // the deck shows it again.
                        start.revision += 1;
                    }
                    let said = words::revoked(&review.of.url);
                    let at = review.at;
                    review.show(at);
                    review.said = Some((said, false));
                }
            }
            Answer::Prepared(Err(why))
            | Answer::Approved(Err(why))
            | Answer::Revoked(Err(why))
            | Answer::Denied(Err(why)) => {
                if let Step::Review(review) = &mut form.step {
                    review.busy = None;
                    review.said = Some((plain(&why), true));
                }
            }
        }
    }
    None
}

/// Whether the key being handled answers nothing in the review that is open:
/// it takes none yet, or the key was held since before it did, as in the
/// trust prompt ([`trust_prompt_ignores_held_key`]).
fn ignores_answers(ui: &UiState) -> bool {
    let form = ui.repository_form.as_ref();
    let Some(Step::Review(review)) = form.map(|form| &form.step) else {
        return false;
    };
    if !review.takes_answers() {
        return true;
    }
    let since = review.drawn.get();
    let held = since.is_some_and(|since| key_held_since_before_arming(ui, since));
    if held {
        review.drawn.set(Some(Instant::now()));
    }
    held
}

pub(super) fn handle_key(key: KeyEvent, ui: &mut UiState) -> Action {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if key.code == KeyCode::Char('c') && ctrl {
        open_quit_confirm(ui, false);
        return Action::Continue;
    }
    let ignored = ignores_answers(ui);
    let Some(form) = ui.repository_form.as_mut() else {
        ui.mode = UiMode::Normal;
        return Action::Continue;
    };
    if key.code == KeyCode::Esc {
        return Action::Repository(Press::Cancel);
    }
    if let Step::Review(review) = &mut form.step
        && let Some(naming) = &mut review.advanced
    {
        return naming.handle_key(key);
    }
    if !matches!(form.step, Step::Form) {
        let asked = form.waiting.is_some();
        let page = 10;
        return match key.code {
            KeyCode::Char('s' | 'a' | 'd' | 'r' | 'b') if ignored => Action::Continue,
            KeyCode::Char('s') if !asked => Action::Repository(Press::Start),
            KeyCode::Char('a') if asked => Action::Repository(Press::Start),
            KeyCode::Char('d') if asked => Action::Repository(Press::Deny),
            KeyCode::Char('r') => Action::Repository(Press::Revoke),
            KeyCode::Char('b') => Action::Repository(Press::Advanced),
            KeyCode::Right | KeyCode::Tab => Action::Repository(Press::Team(1)),
            KeyCode::Left | KeyCode::BackTab => Action::Repository(Press::Team(-1)),
            KeyCode::Down | KeyCode::Char('j') => Action::Repository(Press::Scroll(1)),
            KeyCode::Up | KeyCode::Char('k') => Action::Repository(Press::Scroll(-1)),
            KeyCode::PageDown => Action::Repository(Press::Scroll(page)),
            KeyCode::PageUp => Action::Repository(Press::Scroll(-page)),
            _ => Action::Continue,
        };
    }
    let focused = form.focused;
    let last = form.fields().last() == Some(&focused);
    match key.code {
        KeyCode::Enter if last => return Action::Repository(Press::Review),
        KeyCode::Tab | KeyCode::Down | KeyCode::Enter => form.focused = form.moved(1),
        KeyCode::BackTab | KeyCode::Up => form.focused = form.moved(form.fields().len() - 1),
        KeyCode::Left if focused == Field::Start => {
            return Action::Repository(Press::Switch(-1));
        }
        KeyCode::Right | KeyCode::Char(' ') if focused == Field::Start => {
            return Action::Repository(Press::Switch(1));
        }
        _ if focused == Field::Start => {}
        KeyCode::Char('u') if ctrl => form.value_mut(focused).clear(),
        KeyCode::Backspace => {
            form.value_mut(focused).pop();
        }
        KeyCode::Char(c) if !ctrl => form.value_mut(focused).push(c),
        _ => {}
    }
    Action::Continue
}

/// The first line of a paste, into the focused field.
pub(super) fn paste(ui: &mut UiState, text: &str) {
    let Some(form) = ui.repository_form.as_mut() else {
        return;
    };
    let field = form.focused;
    let into = match &mut form.step {
        Step::Form if field != Field::Start => form.value_mut(field),
        Step::Review(review) => match &mut review.advanced {
            Some(naming) => naming.focused_mut(),
            None => return,
        },
        _ => return,
    };
    let line = text.lines().next().unwrap_or_default();
    into.extend(line.chars().filter(|c| !c.is_control()));
}

/// Do what `press` asks.
pub(super) fn press(ui: &mut UiState, press: Press) {
    let Some(form) = ui.repository_form.as_mut() else {
        return;
    };
    if press == Press::Cancel
        && let Step::Review(review) = &mut form.step
        && review.advanced.take().is_some()
    {
        return;
    }
    if press == Press::Cancel {
        // What an agent asked for keeps waiting.
        if matches!(form.step, Step::Form) || form.waiting.is_some() {
            close(ui, None);
        } else {
            form.forget();
            form.step = Step::Form;
        }
        return;
    }
    match &mut form.step {
        Step::Form => match press {
            Press::Focus(field) => form.focused = field,
            Press::Switch(by) => {
                form.focused = Field::Start;
                let at = Starts::ALL.iter().position(|s| *s == form.starts);
                let to = at.unwrap_or(0) as isize + by;
                form.starts = Starts::ALL[to.rem_euclid(Starts::ALL.len() as isize) as usize];
            }
            Press::Review => form.read(),
            _ => {}
        },
        Step::Review(review) if review.advanced.is_some() => name_branches(review, press),
        Step::Review(review) => match press {
            Press::Scroll(by) => {
                let to = review.scroll.saturating_add_signed(by);
                review.scroll = to.min(review.max_scroll.get());
            }
            Press::Team(by) if review.busy.is_none() => {
                let teams = review.of.starts.len() as isize;
                if teams > 1 {
                    review.show((review.at as isize + by).rem_euclid(teams) as usize);
                }
            }
            _ if review.busy.is_some() || !review.takes_answers() => {}
            Press::Start if !review.was_read() => {}
            Press::Start => form.approve(),
            Press::Revoke if review.start().is_some_and(|s| can_revoke(&s.trust)) => form.revoke(),
            Press::Deny => form.deny(),
            Press::Advanced if form.waiting.is_none() => {
                let named = review.start().and_then(|start| start.branches.clone());
                review.advanced = named.map(|named| Naming {
                    values: [named.base, named.role],
                    focused: 0,
                    refusal: None,
                });
            }
            _ => {}
        },
        Step::Reading { .. } | Step::Sent => {}
    }
}

/// Do what `press` asks while the names of the branches are open. New ones are
/// shown in the review, to be read from the start.
fn name_branches(review: &mut Reviewing, press: Press) {
    let Some(naming) = &mut review.advanced else {
        return;
    };
    match press {
        Press::Pattern(at) => naming.focused = at.min(1),
        Press::UseBranches => {
            let at = review.at;
            let Some(start) = review.of.starts.get_mut(at) else {
                return;
            };
            let [base, role] = &naming.values;
            match words::with_branches(start, base, role) {
                Ok(named) => {
                    *start = named;
                    review.advanced = None;
                    review.show(at);
                }
                Err(why) => naming.refusal = Some(format!("{why}.")),
            }
        }
        _ => {}
    }
}

fn can_revoke(trust: &RepositoryTrust) -> bool {
    !matches!(trust, RepositoryTrust::New)
}

/// Where a field's value starts, after ` Subdirectory: `.
const VALUE_AT: u16 = 15;

fn red() -> Style {
    Style::default().fg(palette::status_color(&SessionStatus::Blocked))
}

/// The popup, `rows` high inside its border when the window has the room, and
/// what is inside it.
fn popup(frame: &mut Frame, area: Rect, title: &str, width: u16, rows: usize) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = u16::try_from(rows + 2).unwrap_or(u16::MAX).min(area.height);
    let popup = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" {title} "))
        .border_style(Style::default().fg(Color::Cyan));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    inner
}

/// The buttons and the keys on the last two rows of `inner`.
fn last_rows(
    frame: &mut Frame,
    inner: Rect,
    buttons: &[(&str, &str, Press, bool)],
    keys: &str,
) -> Vec<(Action, Rect)> {
    if inner.height < 2 {
        return Vec::new();
    }
    let row = |from_end: u16| Rect {
        y: inner.bottom() - from_end,
        height: 1,
        ..inner
    };
    let buttons: Vec<Button> = buttons
        .iter()
        .map(|(label, key, press, on)| Button::new(*label, *key, Action::Repository(*press), *on))
        .collect();
    let keys = Paragraph::new(format!(" {keys}")).style(text_primary());
    frame.render_widget(keys, row(1));
    render_modal_button_row(frame, &buttons, row(2), 1)
}

/// `text` in rows of at most `width` cells after `lead`, which the rows below
/// it are indented by.
fn rows(lead: &str, text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    let indent = lead.width();
    let mut out = Vec::new();
    for (i, part) in wrapped(text, width.saturating_sub(indent).max(1))
        .into_iter()
        .enumerate()
    {
        let before = if i == 0 {
            lead.to_string()
        } else {
            " ".repeat(indent)
        };
        out.push(Line::from(vec![
            Span::styled(before, text_dim()),
            Span::styled(part, style),
        ]));
    }
    out
}

/// `text` cut into rows of at most `width` cells, which joined again are
/// `text` as it is drawn: what is approved is read whole. A row ends after a
/// single space where it can, and before several, which its end would hide.
/// One pass, whatever `text` holds: it can come from a repository.
pub(super) fn wrapped(text: &str, width: usize) -> Vec<String> {
    let text = Span::raw(text);
    let mut out = Vec::new();
    let (mut row, mut cells) = (String::new(), 0);
    // Where `row` can end, and its cells up to there.
    let mut end = (0, 0);
    for (cluster, wide) in drawn_clusters(&text) {
        let mut before = row.chars().rev();
        if before.next() == Some(' ') && before.next().is_some_and(|b| b != ' ') {
            let back = usize::from(cluster.starts_with(' '));
            end = (row.len() - back, cells - back);
        }
        while !row.is_empty() && cells + wide > width {
            let rest = if end.0 > 0 {
                row.split_off(end.0)
            } else {
                String::new()
            };
            cells = if end.0 > 0 { cells - end.1 } else { 0 };
            out.push(std::mem::replace(&mut row, rest));
            end = (0, 0);
        }
        row.push_str(cluster);
        cells += wide;
    }
    out.push(row);
    out
}

pub(super) fn render(frame: &mut Frame, area: Rect, form: &RepositoryForm) -> Vec<(Action, Rect)> {
    match &form.step {
        Step::Form if form.waiting.is_some() => render_unread(frame, area, form),
        Step::Form | Step::Sent => render_form(frame, area, form),
        Step::Reading { since } => render_reading(frame, area, form, since.elapsed()),
        Step::Review(review) => render_review(frame, area, form, review),
    }
}

/// The repository an agent asked for could not be read.
fn render_unread(frame: &mut Frame, area: Rect, form: &RepositoryForm) -> Vec<(Action, Rect)> {
    let why = form.refusal.as_deref().unwrap_or_default();
    let lines = rows(" ", why, 72, red());
    let inner = popup(frame, area, words::WAITING_TITLE, 76, lines.len() + 3);
    frame.render_widget(Paragraph::new(lines), body_of(inner));
    let buttons = [("Close", "", Press::Cancel, true)];
    last_rows(frame, inner, &buttons, "It keeps waiting.  Esc: close")
}

/// `inner` without its last two rows.
fn body_of(inner: Rect) -> Rect {
    Rect {
        height: inner.height.saturating_sub(2),
        ..inner
    }
}

fn title(form: &RepositoryForm) -> &'static str {
    match form.waiting {
        Some(_) => words::WAITING_TITLE,
        None => words::REVIEW_TITLE,
    }
}

fn render_reading(
    frame: &mut Frame,
    area: Rect,
    form: &RepositoryForm,
    passed: Duration,
) -> Vec<(Action, Rect)> {
    let lines = if form.waiting.is_some() {
        rows(" ", words::OPENING, 72, text_primary())
    } else {
        let url = plain(form.value(Field::Repository).trim());
        let reading = format!("Reading {url}… {}s", passed.as_secs());
        let mut lines = rows(" ", &reading, 72, text_primary());
        lines.push(Line::default());
        lines.extend(rows(" ", words::READING_NOTE, 72, text_dim()));
        lines
    };
    let inner = popup(frame, area, title(form), 76, lines.len() + 3);
    frame.render_widget(Paragraph::new(lines), body_of(inner));
    let buttons = [("Cancel", "", Press::Cancel, true)];
    last_rows(frame, inner, &buttons, "Esc: cancel")
}

/// The review as rows of text.
fn review_rows(form: &RepositoryForm, review: &Reviewing, width: usize) -> Vec<Line<'static>> {
    let Some(start) = review.start() else {
        return Vec::new();
    };
    let Review {
        team,
        facts,
        mark,
        state,
        changes,
        roles,
        can_revoke,
    } = words::review(&review.of, start);
    let bold = text_primary().add_modifier(Modifier::BOLD);
    let mut out = Vec::new();
    if let Some(name) = team {
        let teams = review.of.starts.len();
        let which = match teams {
            1 => String::new(),
            _ => format!(" ({} of {teams}, ←/→)", review.at + 1),
        };
        out.extend(rows(" Team: ", &format!("{name}{which}"), width, bold));
    }
    let fact = |out: &mut Vec<Line<'static>>, before: &str, fact: &words::Fact| {
        let lead = format!("{before}{}: ", fact.label);
        out.extend(rows(&lead, &fact.value, width, text_primary()));
    };
    for one in &facts {
        fact(&mut out, " ", one);
    }
    out.push(Line::default());
    let marked = match mark {
        Mark::Trusted => text_primary(),
        Mark::New | Mark::Changed => bold.fg(Color::Yellow),
    };
    out.extend(rows(" ", state, width, marked));
    for change in &changes {
        out.extend(rows("   • ", change, width, text_primary()));
    }
    if can_revoke {
        out.extend(rows(" ", words::REVOKE, width, text_dim()));
    }
    for role in &roles {
        out.push(Line::default());
        out.extend(rows(" ", &role.title, width, bold));
        for one in &role.facts {
            fact(&mut out, "   ", one);
        }
    }
    out.push(Line::default());
    if let Some(again) = &form.again {
        let closes = words::replaces(again.team.is_some(), again.stopped.is_some());
        out.extend(rows(" ", closes, width, text_primary()));
    }
    let approves = match (&form.waiting, mark) {
        (Some(_), _) => words::APPROVE_ONLY,
        (None, Mark::Trusted) => words::APPROVED,
        (None, _) => words::APPROVES,
    };
    out.extend(rows(" ", approves, width, text_primary()));
    out
}

/// **Advanced**: the two patterns, over the review.
fn render_naming(frame: &mut Frame, area: Rect, naming: &Naming) -> Vec<(Action, Rect)> {
    const WIDTH: usize = 72;
    let above = rows(" ", words::BRANCHES_NOTE, WIDTH, text_dim());
    let below = match &naming.refusal {
        Some(why) => rows(" ", why, WIDTH, red()),
        None => Vec::new(),
    };
    let first = above.len() + 1;
    let inner = popup(
        frame,
        area,
        words::ADVANCED,
        76,
        first + 3 + below.len() + 3,
    );
    let mut lines = above;
    lines.push(Line::default());
    let mut targets = Vec::new();
    let at = 18;
    let room = usize::from(inner.width).saturating_sub(at + 1).max(1);
    for (i, (label, typed)) in Naming::LABELS.iter().zip(&naming.values).enumerate() {
        let focused = i == naming.focused;
        // The end of a long pattern, where the typing is.
        let skipped = typed.chars().count().saturating_sub(room);
        let value: String = typed.chars().skip(skipped).collect();
        let y = inner.y + (first + i) as u16;
        if y < body_of(inner).bottom() {
            let row = Rect::new(inner.x, y, inner.width, 1);
            targets.push((Action::Repository(Press::Pattern(i)), row));
            if focused {
                let x = inner.x + (at + value.width()) as u16;
                frame.set_cursor_position(Position::new(x, y));
            }
        }
        let style = if focused {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            text_dim()
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {:<17}", format!("{label}:")), style),
            Span::styled(value, text_primary()),
        ]));
    }
    lines.push(Line::default());
    lines.extend(below);
    frame.render_widget(Paragraph::new(lines), body_of(inner));
    let buttons = [
        ("Use", "", Press::UseBranches, true),
        ("Back", "", Press::Cancel, true),
    ];
    let enter = match naming.focused {
        0 => "Enter: next",
        _ => "Enter: use",
    };
    let keys = format!("Tab/↑↓: fields  {enter}  Ctrl+u: clear  Esc: back");
    targets.extend(last_rows(frame, inner, &buttons, &keys));
    targets
}

fn render_review(
    frame: &mut Frame,
    area: Rect,
    form: &RepositoryForm,
    review: &Reviewing,
) -> Vec<(Action, Rect)> {
    if let Some(naming) = &review.advanced {
        return render_naming(frame, area, naming);
    }
    let full = 100u16.min(area.width.saturating_sub(2));
    let width = usize::from(full.saturating_sub(3)).max(1);
    let lines = review_rows(form, review, width);
    let said = match (&review.busy, &review.said) {
        (Some(busy), _) => rows(" ", busy, width, text_dim()),
        (None, Some((said, failed))) => rows(
            " ",
            said,
            width,
            if *failed { red() } else { text_primary() },
        ),
        _ => Vec::new(),
    };
    let inner = popup(frame, area, title(form), full, lines.len() + said.len() + 3);
    let below = said.len().min(usize::from(inner.height.saturating_sub(3)));
    let body = usize::from(inner.height.saturating_sub(2)).saturating_sub(below);
    let max_scroll = lines.len().saturating_sub(body);
    let scroll = review.scroll.min(max_scroll);
    review.max_scroll.set(max_scroll);
    // On a terminal too narrow for a row, its end is not on the screen.
    let whole = lines
        .iter()
        .all(|row| row.width() <= usize::from(inner.width));
    if body > 0 && scroll == max_scroll && whole {
        review.read.set(true);
    }
    if review.drawn.get().is_none() {
        review.drawn.set(Some(Instant::now()));
    }
    let shown: Vec<Line> = lines.into_iter().skip(scroll).take(body).collect();
    let part = |y: usize, height: usize| Rect {
        y: inner.y + y as u16,
        height: height as u16,
        ..inner
    };
    frame.render_widget(Paragraph::new(shown), part(0, body));
    frame.render_widget(
        Paragraph::new(said.into_iter().take(below).collect::<Vec<_>>()),
        part(body, below),
    );
    let (idle, read) = (review.busy.is_none(), review.was_read());
    let revoke = idle && review.start().is_some_and(|s| can_revoke(&s.trust));
    let mut buttons = match form.waiting {
        Some(_) => vec![
            ("Approve", "a", Press::Start, idle && read),
            ("Deny", "d", Press::Deny, idle),
        ],
        None => vec![("Start", "s", Press::Start, idle && read)],
    };
    if form.waiting.is_none() && review.start().is_some_and(|s| s.branches.is_some()) {
        buttons.push((words::ADVANCED, "b", Press::Advanced, idle));
    }
    if revoke {
        buttons.push(("Revoke trust", "r", Press::Revoke, true));
    }
    buttons.push(match form.waiting {
        Some(_) => ("Close", "Esc", Press::Cancel, true),
        None => ("Back", "Esc", Press::Cancel, true),
    });
    let keys = match (read, max_scroll > 0) {
        (false, _) => READ_ON,
        (true, true) => "↑↓: scroll",
        (true, false) => "",
    };
    last_rows(frame, inner, &buttons, keys)
}

fn render_form(frame: &mut Frame, area: Rect, form: &RepositoryForm) -> Vec<(Action, Rect)> {
    let fields = form.fields();
    let below = match &form.refusal {
        Some(why) => rows(" ", why, 72, red()),
        None => rows(
            " ",
            "Review shows what would run, before anything starts.",
            72,
            text_dim(),
        ),
    };
    let stopped = form.again.as_ref().and_then(|a| a.stopped.as_ref());
    let mut lines = match stopped {
        Some(note) => rows(" ", note, 72, text_primary()),
        None => Vec::new(),
    };
    let above = lines.len();
    // What it was stopped at, the fields, a blank, the text below them, a
    // blank, the buttons, the keys.
    let height = above + fields.len() + below.len() + 4;
    let inner = popup(frame, area, "New Agent", 76, height);
    let mut targets = Vec::new();
    // What of a value fits, with room for the cursor and a size's source.
    let room = usize::from(inner.width.saturating_sub(VALUE_AT + 12)).max(1);
    for (i, field) in fields.iter().copied().enumerate() {
        let y = inner.y + (above + i) as u16;
        let focused = field == form.focused;
        let label = if focused {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            text_dim()
        };
        // The end of a long value, where the typing is.
        let typed = form.value(field);
        let value: String = typed
            .chars()
            .skip(typed.chars().count().saturating_sub(room))
            .collect();
        if y < inner.bottom() {
            let press = match field {
                Field::Start => Press::Switch(1),
                field => Press::Focus(field),
            };
            targets.push((
                Action::Repository(press),
                Rect::new(inner.x, y, inner.width, 1),
            ));
            if focused {
                let at = value.width() as u16;
                frame.set_cursor_position(Position::new(inner.x + VALUE_AT + at, y));
            }
        }
        let noted = match field {
            Field::Start => text_primary(),
            _ => text_dim(),
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {:<14}", format!("{}:", field.label())), label),
            Span::styled(value, text_primary()),
            Span::styled(form.note(field), noted),
        ]));
    }
    lines.push(Line::default());
    lines.extend(below);
    // The buttons keep their row on a terminal too short for everything.
    let body = body_of(inner);
    frame.render_widget(Paragraph::new(lines), body);
    targets.retain(|(_, row)| row.y < body.bottom());
    let enter = if fields.last() == Some(&form.focused) {
        "Enter: review"
    } else {
        "Enter: next"
    };
    let buttons = [
        ("Review", "", Press::Review, true),
        ("Cancel", "", Press::Cancel, true),
    ];
    let keys = format!("Tab/↑↓: fields  {enter}  Ctrl+u: clear  Esc: cancel");
    targets.extend(last_rows(frame, inner, &buttons, &keys));
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::daemon_protocol::AttachResponse;
    use crate::substrate::repository::RepositoryRole;
    use crate::substrate::settings::{SettingEntry, SettingSource};
    use crate::substrate::sizes::{AgentSize, GivenBy};
    use spec::spec;

    const URL: &str = "https://github.com/acme/widgets";
    const COMMIT: &str = "3f1c0e8a5b7d2946c1e0f3a8b6d4297510acbe88";

    fn settings() -> SubstrateSettingsView {
        let entry = |key: &str, value: &str| SettingEntry {
            key: key.to_string(),
            value: Some(value.to_string()),
            source: SettingSource::Default,
            description: String::new(),
        };
        SubstrateSettingsView {
            file: String::new(),
            entries: vec![entry("size.cpu", "2"), entry("size.memory", "4Gi")],
            problems: Vec::new(),
            being_removed: false,
        }
    }

    fn opened() -> UiState {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        ui.repository_form = Some(RepositoryForm::new("claude".into(), Some(&settings())));
        ui.mode = UiMode::RepositoryForm;
        ui
    }

    fn form(ui: &UiState) -> &RepositoryForm {
        ui.repository_form.as_ref().expect("the form is open")
    }

    /// What the keys make of the form, as the dispatcher applies them.
    fn keys(ui: &mut UiState, codes: &[KeyCode]) {
        for code in codes {
            match handle_key(KeyEvent::new(*code, KeyModifiers::NONE), ui) {
                Action::Repository(asked) => press(ui, asked),
                Action::Continue => {}
                other => panic!("{other:?}"),
            }
        }
    }

    fn type_text(ui: &mut UiState, text: &str) {
        for c in text.chars() {
            let code = if c == '\t' {
                KeyCode::Tab
            } else {
                KeyCode::Char(c)
            };
            keys(ui, &[code]);
        }
    }

    /// Have `field` hold `text`.
    fn type_into(ui: &mut UiState, field: Field, text: &str) {
        let form = ui.repository_form.as_mut().unwrap();
        *form.value_mut(field) = text.into();
    }

    fn drawn(ui: &UiState, width: u16, height: u16) -> (String, Vec<(Action, Rect)>) {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        let mut targets = Vec::new();
        terminal
            .draw(|frame| targets = render(frame, frame.area(), form(ui)))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        (text, targets)
    }

    /// `text` without the popup's border and the breaks between rows.
    fn flat(text: &str) -> String {
        let text = text.replace('│', " ");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The deck's answer, as the next frame takes it.
    fn answered(ui: &mut UiState, answer: Answer) -> Option<Box<NewPaneRequest>> {
        form(ui).tx.send(answer).unwrap();
        drain(ui)
    }

    /// Draw the review, and let the time pass in which it takes no answer.
    fn seen(ui: &UiState) -> String {
        let text = drawn(ui, 100, 50).0;
        let Step::Review(review) = &form(ui).step else {
            panic!("no review:\n{text}");
        };
        review
            .drawn
            .set(Some(Instant::now() - Duration::from_secs(1)));
        text
    }

    fn role(name: &str, start: bool) -> RepositoryRole {
        RepositoryRole {
            name: name.into(),
            start,
            agent: "Claude Code".into(),
            command: "claude --model haiku".into(),
            description: Some(format!("The {name} of the team.")),
            credentials: vec![
                "Claude subscription for api.anthropic.com from Secret agent-logins, sent as \
                 \"Authorization: Bearer …\""
                    .into(),
            ],
            files: vec![".claude/settings.json".into()],
            any_change: None,
            size: sized("2", "8Gi", GivenBy::Deck),
            project_image: None,
        }
    }

    fn sized(cpu: &str, memory: &str, by: GivenBy) -> AgentSize {
        let mut size = AgentSize::default();
        let named = |v: &str| (!v.is_empty()).then(|| v.to_string());
        let numbers = SizeSettings {
            cpu: named(cpu),
            memory: named(memory),
            image: None,
        };
        size.over(&numbers, by);
        size
    }

    fn team(name: &str, trust: RepositoryTrust) -> RepositoryStart {
        RepositoryStart {
            orchestration: Some(name.into()),
            default: false,
            on_demand: false,
            roles: vec![role("lead", true), role("coder", false)],
            branches: Some(Default::default()),
            trust,
            digest: format!("digest of {name}"),
            revision: 3,
            folder: None,
            size: None,
        }
    }

    fn resolved(starts: Vec<RepositoryStart>) -> ResolvedRepository {
        ResolvedRepository {
            url: URL.into(),
            branch: Some("main".into()),
            commit: COMMIT.into(),
            starts,
        }
    }

    fn found(starts: Vec<RepositoryStart>) -> Answer {
        Answer::Read(Ok(resolved(starts)))
    }

    fn prepared() -> Answer {
        Answer::Prepared(Ok(RepositoryAnswer::Prepared(PreparedRepositoryStart {
            prepared: "0123456789abcdef0123456789abcdef".into(),
            project_dir: "/state/repository-runs/0123/widgets".into(),
            news: Vec::new(),
        })))
    }

    /// The review of a team in `trust`, its text seen.
    fn reviewing(trust: RepositoryTrust) -> UiState {
        let mut ui = opened();
        type_text(&mut ui, URL);
        press(&mut ui, Press::Switch(1));
        press(&mut ui, Press::Review);
        assert!(answered(&mut ui, found(vec![team("build", trust)])).is_none());
        seen(&ui);
        ui
    }

    fn busy(ui: &UiState) -> bool {
        matches!(&form(ui).step, Step::Review(review) if review.busy.is_some())
    }

    /// Scenario: open New agent on a deck in a cluster whose agents get 2 CPUs and 4Gi. The form asks for the repository, says what an empty branch and folder mean and that both numbers are the deck's. A typed memory reads "set here". Switched to a team it asks for a name and a task instead of a command and a size.
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_the_form_asks_for_one_agent_or_a_team() {
        let mut ui = opened();
        insta::assert_snapshot!("repository_form", drawn(&ui, 100, 30).0);
        type_text(&mut ui, &format!("{URL}\tfeature\tpackages/app\t\t\t16Gi"));
        insta::assert_snapshot!("repository_form_filled", drawn(&ui, 100, 30).0);
        press(&mut ui, Press::Focus(Field::Start));
        keys(&mut ui, &[KeyCode::Right]);
        insta::assert_snapshot!("repository_form_team", drawn(&ui, 100, 30).0);
    }

    /// Scenario: press Review with no repository, then with no command. Nothing is read, and the form says what is missing.
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_nothing_is_read_without_a_repository_or_a_command() {
        let mut ui = opened();
        press(&mut ui, Press::Review);
        assert!(drawn(&ui, 100, 30).0.contains(NO_REPOSITORY));
        type_text(&mut ui, URL);
        press(&mut ui, Press::Focus(Field::Command));
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        handle_key(ctrl_u, &mut ui);
        press(&mut ui, Press::Review);
        assert!(drawn(&ui, 100, 30).0.contains(NO_COMMAND));
        press(&mut ui, Press::Switch(1));
        press(&mut ui, Press::Review);
        assert!(matches!(form(&ui).step, Step::Reading { .. }), "a team");
    }

    /// Scenario: fill the form and press Enter on its last field. The form says it reads the repository and for how long, and Esc goes back to everything typed; the answer that arrives afterwards changes nothing. Read again and refused, the form shows the deck's reason, with its control characters written out.
    #[spec("substrate/start/003")]
    #[test]
    fn start_003_reading_can_be_cancelled_and_a_refusal_comes_back_to_the_form() {
        let mut ui = opened();
        paste(&mut ui, &format!(" {URL} \nrm -rf"));
        press(&mut ui, Press::Focus(Field::Command));
        keys(&mut ui, &[KeyCode::Enter]);
        insta::assert_snapshot!("repository_reading", drawn(&ui, 100, 30).0);
        let late = form(&ui).tx.clone();
        keys(&mut ui, &[KeyCode::Esc]);
        assert!(late.send(found(vec![])).is_err(), "nobody waits for it");
        assert!(drain(&mut ui).is_none());
        assert!(drawn(&ui, 100, 30).0.contains(URL));

        press(&mut ui, Press::Review);
        answered(
            &mut ui,
            Answer::Read(Err("no branch named \u{1b}[31mnext".into())),
        );
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains(URL), "{text}");
        assert!(text.contains("no branch named \\u{1b}[31mnext"), "{text}");
        keys(&mut ui, &[KeyCode::Esc]);
        assert_eq!(ui.mode, UiMode::Normal);
    }

    /// Scenario: draw the form on a terminal too short for all of it. Review and Cancel are still there, and no click target lies outside the form or over them.
    #[test]
    fn a_short_terminal_keeps_the_buttons() {
        let ui = opened();
        for height in 3..14 {
            let (text, targets) = drawn(&ui, 60, height);
            assert!(height < 4 || text.contains("[Review]"), "{height}\n{text}");
            for (action, rect) in &targets {
                assert!(rect.bottom() < height.max(1), "{action:?} {rect:?}");
            }
        }
    }

    /// Scenario: have a repository with a new team read. The review names the repository, branch and commit, says the team is new, and shows each role's agent, command and credential in words; pressing s approves it, and the start that follows opens the team in the folder the deck prepared, under the name typed.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_start_starts_the_team_that_was_shown() {
        let mut ui = reviewing(RepositoryTrust::New);
        insta::assert_snapshot!("repository_review_new", seen(&ui));
        keys(&mut ui, &[KeyCode::Char('s')]);
        assert!(busy(&ui), "it was sent");
        let request = answered(&mut ui, prepared()).expect("starts");
        assert_eq!(ui.mode, UiMode::Normal);
        assert_eq!(
            request.dir,
            Path::new("/state/repository-runs/0123/widgets")
        );
        let team = request.orchestration_config.expect("a team");
        assert_eq!(team.name, "build");
        assert_eq!(team.orchestrator_role_index(), 0);
        assert_eq!(
            team.roles[1].resolved_agent_type(),
            Some(AgentType::ClaudeCode)
        );
        let from = request.repository.expect("from the repository");
        assert_eq!(
            from.prepared.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert_eq!(from.url, URL);
    }

    /// Scenario: read a repository for one agent with a typed memory. The review shows it beside the deck's CPU, and Start sends the command and what the deck prepared, and names the agent after the repository.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_one_agent_starts_with_its_size() {
        let mut ui = opened();
        type_text(&mut ui, &format!("{URL}\tfeature\tpackages/app\t\t\t16Gi"));
        press(&mut ui, Press::Review);
        let mut one = team("", RepositoryTrust::New);
        one.orchestration = None;
        one.roles = vec![RepositoryRole {
            description: None,
            ..role("", true)
        }];
        answered(&mut ui, found(vec![one]));
        let text = flat(&seen(&ui));
        assert!(text.contains("The agent"), "{text}");
        assert!(
            text.contains("2 CPU (the deck's default), 16Gi memory (given for this start)"),
            "{text}"
        );
        press(&mut ui, Press::Start);
        let request = answered(&mut ui, prepared()).expect("starts");
        assert!(request.orchestration_config.is_none());
        let from = request.repository.unwrap();
        assert_eq!(from.branch.as_deref(), Some("feature"));
        assert_eq!(from.subdirectory.as_deref(), Some("packages/app"));
        assert!(from.prepared.is_some());
        assert_eq!(
            (request.name.as_str(), request.command.as_str()),
            ("widgets", "claude")
        );
    }

    /// Scenario: type a memory for a team, once as a word and once as 16Gi. The word is refused before the deck is asked to read anything; the number is said to be for each agent, and the review shows it for both roles, over what the project file gives one.
    #[spec("substrate/sizes/004")]
    #[test]
    fn sizes_004_a_size_for_a_team_is_each_agents() {
        let mut ui = opened();
        press(&mut ui, Press::Switch(1));
        let (text, _) = drawn(&ui, 100, 30);
        assert!(
            text.contains("each agent: the project file's, or"),
            "{text}"
        );
        type_into(&mut ui, Field::Repository, URL);
        type_into(&mut ui, Field::Memory, "plenty");
        press(&mut ui, Press::Review);
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains("Memory: it is not a size"), "{text}");
        type_into(&mut ui, Field::Memory, "16Gi");
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains("16Gi, for each agent"), "{text}");
        press(&mut ui, Press::Review);
        let mut team = team("build", RepositoryTrust::New);
        team.roles[1].size = sized("4", "32Gi", GivenBy::Project);
        answered(&mut ui, found(vec![team]));
        let text = flat(&seen(&ui));
        for size in [
            "2 CPU (the deck's default), 16Gi memory (given for this start)",
            "4 CPU (from the project file), 16Gi memory (given for this start)",
        ] {
            assert!(text.contains(size), "{text}");
        }
        let given = form(&ui).size();
        let Step::Review(review) = &form(&ui).step else {
            panic!()
        };
        assert_eq!(review.start().unwrap().size, Some(given));
    }

    /// Scenario: open New agent on a cluster deck whose settings name an image. The form says it is the deck's default and names it in short; for a team it says only whose it is. Type a tag for one agent, and it is refused before the deck reads anything; with a digest the review shows the image in full, and that it was given for this start.
    #[spec("substrate/sizes/011")]
    #[test]
    fn sizes_011_an_image_is_typed_like_a_size() {
        let image = |name: &str| {
            format!(
                "registry.example.com/acme/{name}@sha256:{}",
                "1a2b3c4d".repeat(8)
            )
        };
        let mut ui = opened();
        let entry = |key: &str, value: Option<String>| SettingEntry {
            key: key.into(),
            value,
            source: SettingSource::Default,
            description: String::new(),
        };
        for (set, short) in [(None, "agent@"), (Some(image("tools")), "tools@")] {
            let settings = SubstrateSettingsView {
                entries: vec![
                    entry("image", set),
                    entry("agent_image", Some(image("agent"))),
                ],
                ..settings()
            };
            let mut form = RepositoryForm::new("claude".into(), Some(&settings));
            let note = format!("the deck's default: {short}sha256:1a2b3c4d1a2b…");
            assert_eq!(form.note(Field::Image), note);
            form.starts = Starts::Team;
            let note = "each agent: the project file's, or the deck's default";
            assert_eq!(form.note(Field::Image), note);
        }
        type_into(&mut ui, Field::Repository, URL);
        type_into(&mut ui, Field::Image, "tools:1.0");
        press(&mut ui, Press::Review);
        let (text, _) = drawn(&ui, 100, 30);
        assert!(text.contains("Image: it is not pinned by digest"), "{text}");
        type_into(&mut ui, Field::Image, &image("mine"));
        press(&mut ui, Press::Review);
        let alone = RepositoryStart {
            orchestration: None,
            branches: None,
            roles: vec![role("", false)],
            ..team("alone", RepositoryTrust::New)
        };
        answered(&mut ui, found(vec![alone]));
        // A digest is longer than a row, so it is broken over two.
        let close = |text: &str| text.split_whitespace().collect::<String>();
        let text = flat(&seen(&ui));
        let full = format!("Image: {} (given for this start)", image("mine"));
        assert!(close(&text).contains(&close(&full)), "{text}");
    }

    /// Scenario: type an image for a team whose project file names another for its coder. The review shows both for the coder, in full: the typed one, given for this start, and the project file's, which is approved with it. The lead has the typed one alone.
    #[spec("substrate/trust/022")]
    #[test]
    fn trust_022_the_review_draws_an_approved_image_this_start_does_not_run() {
        let image = |name: &str| {
            let digest = "1a2b3c4d".repeat(8);
            format!("registry.example.com/acme/{name}@sha256:{digest}")
        };
        let mut ui = opened();
        press(&mut ui, Press::Switch(1));
        type_into(&mut ui, Field::Repository, URL);
        type_into(&mut ui, Field::Image, &image("mine"));
        press(&mut ui, Press::Review);
        let mut team = team("build", RepositoryTrust::New);
        team.roles[1].project_image = Some(image("tools"));
        answered(&mut ui, found(vec![team]));
        seen(&ui);
        // Long references are broken over rows.
        let text = drawn(&ui, 100, 80).0.replace('│', " ");
        let text = text.split_whitespace().collect::<String>();
        let runs = format!("Image:{}(givenforthisstart)", image("mine"));
        assert_eq!(text.matches(&runs).count(), 2, "{text}");
        let named = format!("Imageintheprojectfile:{}(notrun", image("tools"));
        assert_eq!(text.matches(&named).count(), 1, "{text}");
    }

    /// Scenario: read a trusted repository whose lead's prompt changed, and one whose coder has a new command. The first says what changed without asking, the second what changed since it was approved, and both offer Revoke trust; pressing it leaves the team shown as new, with what a revoke does.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_the_review_says_what_changed_and_revokes() {
        let news = vec!["role lead's prompt changed".to_string()];
        let mut ui = reviewing(RepositoryTrust::Trusted { news });
        insta::assert_snapshot!("repository_review_news", seen(&ui));
        keys(&mut ui, &[KeyCode::Char('r')]);
        answered(&mut ui, Answer::Revoked(Ok(true)));
        let text = seen(&ui);
        assert!(flat(&text).contains(&words::revoked(URL)), "{text}");
        assert!(text.contains("New: no person has approved it"), "{text}");
        assert!(!text.contains("[Revoke trust"), "{text}");

        let changes = vec!["role coder's command changed".to_string()];
        let ui = reviewing(RepositoryTrust::Changed { changes });
        insta::assert_snapshot!("repository_review_changed", seen(&ui));
    }

    /// Scenario: open the review on a terminal that shows only its beginning, and press s. Nothing is approved and the key row says to read on; scrolled to the end it is, but not by a key pressed as the review appeared. A trusted start can be started without reading on.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_nothing_is_approved_before_it_could_be_read() {
        let mut ui = reviewing(RepositoryTrust::New);
        let at = |ui: &mut UiState, read, since| {
            let Step::Review(review) = &mut ui.repository_form.as_mut().unwrap().step else {
                panic!()
            };
            review.read.set(read);
            review.drawn.set(since);
        };
        at(
            &mut ui,
            false,
            Some(Instant::now() - Duration::from_secs(1)),
        );
        let (text, targets) = drawn(&ui, 80, 14);
        assert!(text.contains(READ_ON), "{text}");
        let starts = |targets: &[(Action, Rect)]| {
            let mut all = targets.iter();
            all.any(|(a, _)| matches!(a, Action::Repository(Press::Start)))
        };
        assert!(!starts(&targets));
        press(&mut ui, Press::Start);
        assert!(!busy(&ui), "the end was not shown");
        for _ in 0..10 {
            keys(&mut ui, &[KeyCode::PageDown]);
            drawn(&ui, 80, 14);
        }
        assert!(starts(&drawn(&ui, 80, 14).1));
        let mut trusted = reviewing(RepositoryTrust::Trusted { news: vec![] });
        at(&mut trusted, false, None);
        assert!(starts(&drawn(&trusted, 80, 14).1), "nothing is approved");
        at(&mut ui, true, None);
        drawn(&ui, 80, 14);
        press(&mut ui, Press::Start);
        assert!(!busy(&ui), "a key already under way");
        at(&mut ui, true, Some(Instant::now() - Duration::from_secs(1)));
        press(&mut ui, Press::Start);
        assert!(busy(&ui));
    }

    /// Scenario: the review of a team shows its base branch and its coder's. Pressing b opens Advanced with both patterns as they are; Esc leaves them. A pattern without {run} is refused there, naming the rule. Then a usable one is typed and used: the review shows the branches it makes, and is read from the start again. A start an agent asked for has no Advanced.
    #[spec("substrate/branches/005")]
    #[test]
    fn branches_005_advanced_names_the_branches_of_one_start() {
        let mut ui = reviewing(RepositoryTrust::New);
        let text = seen(&ui);
        assert!(
            text.contains("Base branch: deck/build/{run}/base"),
            "{text}"
        );
        assert!(text.contains("Branch: deck/build/{run}/coder"), "{text}");
        keys(&mut ui, &[KeyCode::Char('b')]);
        insta::assert_snapshot!("repository_branches", drawn(&ui, 100, 30).0);
        keys(&mut ui, &[KeyCode::Esc]);
        assert_eq!(seen(&ui), text);

        keys(&mut ui, &[KeyCode::Char('b')]);
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        handle_key(ctrl_u, &mut ui);
        type_text(&mut ui, "sab");
        keys(&mut ui, &[KeyCode::Enter, KeyCode::Enter]);
        let refused = drawn(&ui, 100, 30).0;
        assert!(
            flat(&refused).contains("`base` (sab) needs {run}"),
            "{refused}"
        );
        assert!(!busy(&ui), "a letter typed is no answer");
        keys(&mut ui, &[KeyCode::Tab]);
        paste(&mut ui, "/{run}\nmore");
        press(&mut ui, Press::UseBranches);
        let Step::Review(review) = &form(&ui).step else {
            panic!()
        };
        assert!(!review.read.get(), "it is to be read again");
        let named = review.start().unwrap().branches.clone().unwrap();
        assert_eq!(named.base, "sab/{run}");
        let text = seen(&ui);
        assert!(text.contains("Base branch: sab/{run}"), "{text}");
        keys(&mut ui, &[KeyCode::Char('s')]);
        assert!(busy(&ui));

        let mut asked = reviewing(RepositoryTrust::New);
        asked.repository_form.as_mut().unwrap().waiting = Some(TrustRequest {
            id: 7,
            project: URL.into(),
            config_dir: String::new(),
            orchestration: "team build".into(),
            digest: "digest of build".into(),
            asked_by: "dispatch".into(),
            from_repository: true,
        });
        assert!(!seen(&asked).contains("[Advanced"));
        keys(&mut asked, &[KeyCode::Char('b')]);
        assert!(seen(&asked).contains("Role coder"));
    }

    /// Scenario: a repository holds two teams, the second its default. The review opens on the default, the arrow shows the other, and Start is for the one on the screen. The deck refuses it: the review stays with the reason. A role that does not start brings the form back with everything typed.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_another_team_is_a_key_away_and_a_refusal_loses_nothing() {
        let mut ui = opened();
        type_text(&mut ui, URL);
        press(&mut ui, Press::Switch(1));
        press(&mut ui, Press::Review);
        let mut second = team("release", RepositoryTrust::New);
        second.default = true;
        let starts = vec![team("build", RepositoryTrust::New), second];
        answered(&mut ui, found(starts));
        assert!(seen(&ui).contains("Team: release (2 of 2"));
        keys(&mut ui, &[KeyCode::Right]);
        assert!(drawn(&ui, 100, 50).0.contains("Team: build (1 of 2"));
        press(&mut ui, Press::Start);
        assert!(!busy(&ui), "the other team was only just shown");
        seen(&ui);
        press(&mut ui, Press::Start);
        answered(
            &mut ui,
            Answer::Prepared(Err("stale-revision: it changed since".into())),
        );
        let said = seen(&ui);
        assert!(said.contains("it changed since"), "{said}");
        assert!(
            !said.contains("stale-revision"),
            "no code of the deck's: {said}"
        );
        press(&mut ui, Press::Start);
        let request = answered(&mut ui, prepared()).unwrap();
        assert_eq!(request.orchestration_config.unwrap().name, "build");
        assert!(refused(&mut ui, "role coder did not start: no capacity"));
        assert_eq!(ui.mode, UiMode::RepositoryForm);
        let text = drawn(&ui, 100, 30).0;
        assert!(text.contains(URL) && text.contains("role coder"), "{text}");
        press(&mut ui, Press::Cancel);
        assert!(!refused(&mut ui, "another start"));
    }

    fn waits() -> AppState {
        let mut state = AppState::default();
        state.trust_requests = Some(TrustRequestList {
            revision: 1,
            requests: vec![TrustRequest {
                id: 7,
                project: URL.into(),
                config_dir: String::new(),
                orchestration: "team build".into(),
                digest: "digest of build".into(),
                asked_by: "dispatch".into(),
                from_repository: true,
            }],
        });
        state
    }

    /// Scenario: an agent asked for a team of a repository no person approved. Nothing opens by itself; opened, it is the same review, of that team alone, with Approve, Deny and Close. Close leaves it waiting, Approve starts nothing here and leaves the status line empty, an earlier message included, and Deny says the agent was told.
    #[spec("substrate/trust/012")]
    #[test]
    fn trust_012_a_waiting_start_opens_in_the_same_review() {
        let snapshot = waits();
        let open = || {
            let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
            assert_eq!(waiting(&ui, &snapshot), 1);
            assert!(open_waiting(&mut ui, &snapshot));
            assert_eq!(waiting(&ui, &snapshot), 0, "it is on the screen");
            let start = team("build", RepositoryTrust::New);
            answered(&mut ui, found(vec![start]));
            let text = seen(&ui);
            (ui, text)
        };
        let (mut ui, text) = open();
        insta::assert_snapshot!("repository_review_waiting", text);
        keys(&mut ui, &[KeyCode::Char('s'), KeyCode::Esc]);
        assert_eq!((ui.mode, waiting(&ui, &snapshot)), (UiMode::Normal, 1));

        let said = |ui: &UiState| ui.status_message.as_ref().unwrap().0.clone();
        let (mut ui, _) = open();
        ui.status_message = Some(("an earlier message".into(), Instant::now()));
        keys(&mut ui, &[KeyCode::Char('a')]);
        assert!(busy(&ui));
        let trusted = team("build", RepositoryTrust::Trusted { news: vec![] });
        let now = Answer::Approved(Ok(resolved(vec![trusted])));
        assert!(answered(&mut ui, now).is_none(), "nothing starts");
        assert_eq!(ui.status_message, None, "an approval says nothing");
        let (mut ui, _) = open();
        keys(&mut ui, &[KeyCode::Char('d')]);
        answered(&mut ui, Answer::Denied(Ok(())));
        assert_eq!(said(&ui), words::denied("team build"));
        assert_eq!(ui.mode, UiMode::Normal);
    }

    /// Scenario: a person starts a team the review calls approved, or approves one that waits, after its trust was taken back elsewhere. Nothing starts: the review says to look again and shows the team as new, its text to be read and its keys to wait once more.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_a_start_that_is_not_trusted_any_more_is_reviewed_again() {
        let trusted = RepositoryTrust::Trusted { news: vec![] };
        let mut ui = reviewing(trusted.clone());
        press(&mut ui, Press::Start);
        let now = resolved(vec![team("build", RepositoryTrust::New)]);
        let asks = Answer::Prepared(Ok(RepositoryAnswer::Asks(now.clone())));
        assert!(answered(&mut ui, asks).is_none());
        press(&mut ui, Press::Start);
        assert!(!busy(&ui), "it is a new review");
        let text = seen(&ui);
        assert!(flat(&text).contains(words::LOOK_AGAIN), "{text}");
        assert!(text.contains("New: no person has approved it"), "{text}");
        press(&mut ui, Press::Start);
        assert!(busy(&ui));

        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        assert!(open_waiting(&mut ui, &waits()));
        answered(&mut ui, found(vec![team("build", trusted)]));
        seen(&ui);
        press(&mut ui, Press::Start);
        assert!(answered(&mut ui, Answer::Approved(Ok(now))).is_none());
        assert!(flat(&seen(&ui)).contains(words::LOOK_AGAIN));
        assert_eq!(ui.mode, UiMode::RepositoryForm);
    }

    /// Scenario: an agent was stopped at its 8Gi of memory, and a person starts it again. The form says at what it was stopped and what it suggests, with that typed in; the review says that the stopped agent is closed and that its sandbox holds nothing to get at. For a start that failed the form has no such line.
    #[spec("substrate/memory/010")]
    #[test]
    fn memory_010_the_form_says_what_it_was_stopped_at_and_suggests_more() {
        let was = |stopped_at: Option<&str>| StartAgain {
            repository: serde_json::from_value(serde_json::json!({"url": URL})).unwrap(),
            command: Some("claude".into()),
            size: Some(crate::substrate::settings::SizeSettings {
                cpu: None,
                memory: Some("16Gi".into()),
                image: None,
            }),
            stopped_at: stopped_at.map(String::from),
            ..StartAgain::default()
        };
        let note = "It was stopped at 8Gi. Suggested: 16Gi.";
        for stopped in [true, false] {
            let mut ui = opened();
            let filled = was(stopped.then_some("8Gi"));
            ui.repository_form
                .as_mut()
                .unwrap()
                .fill("7".into(), filled);
            let shown = drawn(&ui, 100, 50).0;
            assert_eq!(shown.contains(note), stopped, "{shown}");
            assert_eq!(form(&ui).value(Field::Memory), "16Gi");
        }
        let closes = words::replaces(false, true);
        assert!(closes.contains("Its sandbox holds nothing"), "{closes}");
    }

    /// Scenario: a person holds `s` while the repository is read, and the review appears under it. However long the key repeats nothing is approved; let go and pressed again it is. The same holds for a team shown by the arrow, and for a key that arrives while another is held.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_a_held_key_answers_nothing() {
        let mut ui = reviewing(RepositoryTrust::New);
        let arrives = |ui: &mut UiState, code: KeyCode, began: Duration| {
            let now = Instant::now();
            ui.key_press = Some(KeyPress {
                code,
                modifiers: KeyModifiers::NONE,
                began: now - began,
                last: now,
            });
            keys(ui, &[code]);
        };
        // Shown a second ago, with the key down for five.
        for _ in 0..3 {
            arrives(&mut ui, KeyCode::Char('s'), Duration::from_secs(5));
            assert!(!busy(&ui));
            seen(&ui);
        }
        arrives(&mut ui, KeyCode::Down, Duration::from_secs(5));
        arrives(&mut ui, KeyCode::Char('s'), Duration::ZERO);
        assert!(!busy(&ui), "a stream of keys has not ended");
        seen(&ui);
        arrives(&mut ui, KeyCode::Char('s'), Duration::ZERO);
        assert!(busy(&ui), "a press of its own");
    }

    /// Scenario: a command holds wide characters, two spaces in a row and one no terminal shows, and other texts are very long. The review draws all of it whatever the width: no row is wider than its place, the rows joined are the command, the hidden character is written out, and on a terminal too narrow for a row nothing can be approved.
    #[spec("substrate/trust/011")]
    #[test]
    fn trust_011_what_is_approved_is_drawn_whole() {
        let command = crate::untrusted_text::lossless(&format!(
            "claude '{}  sa\u{200b}fe' --dangerously-skip-permissions",
            "漢字".repeat(30)
        ));
        assert!(command.contains("sa\\u{200b}fe"));
        for width in [2, 7, 20, 61] {
            let rows = wrapped(&command, width);
            assert!(rows.iter().all(|row| row.width() <= width), "{rows:?}");
            assert_eq!(rows.concat(), command);
            assert!(width < 4 || !rows.iter().any(|row| row.ends_with("  ")));
        }
        assert_eq!(
            wrapped("one two  three", 8),
            ["one two", "  three"].map(String::from)
        );
        for text in [
            "x".repeat(400_000),
            "\u{301}".repeat(400_000),
            format!("a b {}", "漢".repeat(200_000)),
        ] {
            let began = Instant::now();
            assert_eq!(wrapped(&text, 60_000).concat(), text);
            assert!(began.elapsed() < Duration::from_secs(20), "one pass");
        }
        let mut one = team("build", RepositoryTrust::New);
        one.roles[1].command = command;
        let mut ui = opened();
        type_text(&mut ui, URL);
        press(&mut ui, Press::Switch(1));
        press(&mut ui, Press::Review);
        answered(&mut ui, found(vec![one]));
        let read = |ui: &UiState| {
            let Step::Review(review) = &form(ui).step else {
                panic!()
            };
            review.read.replace(false)
        };
        assert!(seen(&ui).contains("--dangerously-skip-permissions"));
        assert!(read(&ui));
        drawn(&ui, 18, 2_000);
        assert!(!read(&ui), "its ends are off the screen");
    }

    /// A deck at `socket` that answers a question about a repository only after
    /// `answers_after`.
    #[cfg(unix)]
    fn slow_deck(socket: &std::path::Path, answers_after: Duration, answer: AttachResponse) {
        use crate::daemon_protocol::{
            CAP_HELLO_FOLLOW_ON, CAP_REPOSITORY_ORCHESTRATION, KIND_RESP, PROTOCOL_VERSION,
            read_frame, write_frame,
        };
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        tokio::spawn(async move {
            loop {
                let (mut reader, mut writer) = listener.accept().await.unwrap().0.into_split();
                let answer = answer.clone();
                tokio::spawn(async move {
                    while let Ok(Some((_, asked))) = read_frame(&mut reader).await {
                        let asked: serde_json::Value = serde_json::from_slice(&asked).unwrap();
                        let mut answer = answer.clone();
                        if asked["op"] == "hello" {
                            answer = AttachResponse::hello(PROTOCOL_VERSION);
                            let can = [CAP_HELLO_FOLLOW_ON, CAP_REPOSITORY_ORCHESTRATION];
                            answer.capabilities = Some(can.map(String::from).to_vec());
                        } else {
                            tokio::time::sleep(answers_after).await;
                        }
                        let answer = serde_json::to_vec(&answer).unwrap();
                        let _ = write_frame(&mut writer, KIND_RESP, &answer).await;
                    }
                });
            }
        });
    }

    /// Scenario: a person has a repository read that takes the deck fourteen minutes. The TUI waits for it, on every connection it uses, and shows the review; past its own limit it says that the deck did not answer.
    #[cfg(unix)]
    #[spec("substrate/trust/011")]
    #[tokio::test(start_paused = true)]
    async fn trust_011_a_long_reading_is_waited_for() {
        let minute = Duration::from_secs(60);
        for (takes, read) in [(14 * minute, true), (READING_CLIENT_LIMIT + minute, false)] {
            let dir = crate::test_temp::tempdir().unwrap();
            let socket = dir.path().join("s");
            let mut answer = AttachResponse::ok();
            answer.resolved_repository = Some(resolved(vec![team("build", RepositoryTrust::New)]));
            slow_deck(&socket, takes, answer);
            let mut ui = opened();
            ui.repository_form.as_mut().unwrap().link = Some(DaemonLink {
                client: DaemonClient::new(socket),
                runtime: tokio::runtime::Handle::current(),
            });
            type_text(&mut ui, URL);
            press(&mut ui, Press::Switch(1));
            press(&mut ui, Press::Review);
            tokio::time::sleep(13 * minute).await;
            assert!(drain(&mut ui).is_none());
            assert!(matches!(form(&ui).step, Step::Reading { .. }));
            tokio::time::sleep(takes - 12 * minute).await;
            drain(&mut ui);
            assert_eq!(matches!(form(&ui).step, Step::Review(_)), read);
            let refusal = form(&ui).refusal.clone().unwrap_or_default();
            assert_eq!(
                refusal.contains("did not answer in time"),
                !read,
                "{refusal}"
            );
        }
    }

    /// Scenario: a waiting start is answered in another client, or a newer request takes its place, while its review is open here or still being opened. It closes and says so. While this client's own answer is under way it stays, for that to end.
    #[spec("substrate/trust/012")]
    #[test]
    fn trust_012_one_settled_elsewhere_closes_its_review() {
        let list = |digest: Option<&str>| {
            let mut list = waits().trust_requests.unwrap();
            match digest {
                Some(digest) => list.requests[0].digest = digest.into(),
                None => list.requests.clear(),
            }
            list
        };
        for reading in [true, false] {
            for gone in [None, Some("a newer digest")] {
                let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
                assert!(open_waiting(&mut ui, &waits()));
                if !reading {
                    let start = team("build", RepositoryTrust::New);
                    answered(&mut ui, found(vec![start]));
                }
                close_settled(&mut ui, &list(Some("digest of build")));
                assert!(ui.repository_form.is_some());
                close_settled(&mut ui, &list(gone));
                assert!(ui.repository_form.is_none() && ui.mode == UiMode::Normal);
                let said = ui.status_message.as_ref().unwrap().0.clone();
                assert_eq!(said, words::settled("team build"));
            }
        }
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        open_waiting(&mut ui, &waits());
        answered(&mut ui, found(vec![team("build", RepositoryTrust::New)]));
        seen(&ui);
        press(&mut ui, Press::Deny);
        close_settled(&mut ui, &list(None));
        assert!(busy(&ui));
    }

    /// Scenario: the connection to the deck is lost while the review of a waiting start is open, and the deck does not answer an Approve given meanwhile. The review stays, with the reason, and nothing is said to be answered. The deck is back with the same start, and Approve approves it.
    #[spec("substrate/trust/012")]
    #[test]
    fn trust_012_a_deck_that_does_not_answer_has_answered_nothing() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        assert!(open_waiting(&mut ui, &waits()));
        answered(&mut ui, found(vec![team("build", RepositoryTrust::New)]));
        let pane = crate::embedded_pane::EmbeddedPaneController::for_render_only_tests();
        poll_trust_requests(&mut ui, &AppState::default(), &pane);
        seen(&ui);
        press(&mut ui, Press::Start);
        assert!(busy(&ui));
        answered(
            &mut ui,
            Answer::Approved(Err("the deck did not answer".into())),
        );
        poll_trust_requests(&mut ui, &AppState::default(), &pane);
        let text = drawn(&ui, 100, 40).0;
        assert!(text.contains("the deck did not answer"), "{text}");
        assert!(ui.status_message.is_none());
        poll_trust_requests(&mut ui, &waits(), &pane);
        seen(&ui);
        press(&mut ui, Press::Start);
        assert!(busy(&ui));
    }

    /// Scenario: the repository of a waiting start cannot be read. The reason is shown with Close, and the start keeps waiting.
    #[spec("substrate/trust/012")]
    #[test]
    fn trust_012_a_waiting_start_that_cannot_be_read_keeps_waiting() {
        let mut ui = UiState::new(DashboardConfig::default(), KeybindingConfig::default());
        assert!(!open_waiting(&mut ui, &AppState::default()));
        assert!(open_waiting(&mut ui, &waits()));
        answered(&mut ui, Answer::Read(Err("the host did not answer".into())));
        let text = drawn(&ui, 100, 30).0;
        assert!(text.contains("the host did not answer"), "{text}");
        assert!(text.contains("It keeps waiting."), "{text}");
        keys(&mut ui, &[KeyCode::Esc]);
        assert_eq!((ui.mode, waiting(&ui, &waits())), (UiMode::Normal, 1));
    }
}

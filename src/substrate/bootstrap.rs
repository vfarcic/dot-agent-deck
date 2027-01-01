//! PRD #2662 M9f: what a repository holds, read before anything is started
//! from it.
//!
//! The deck has none of git's work in its own pod, so it makes an ordinary
//! sandbox that runs the agent host and no agent, asks it
//! ([`crate::agent_host::repo_read`]) and deletes it, whether or not it
//! answered. The sandbox reaches the repository's host and no other, with the
//! deck's git credential for that host. It is in the deck's actor map from before it exists, as one never started, so
//! the next daemon process deletes it when this one goes first.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::cluster_state::SavedAgent;
use super::repository::{READING_LIMIT, RepositorySource};
use super::repository_trust as trust;
use crate::agent_link::frame::{RepositoryContents, RepositoryQuestion};
use crate::agent_link::reader::Reader;
use crate::agent_link::remote_pty::{FIRST_ATTACH_LIMIT, RemoteLaunch};
use crate::agent_pty::AgentPtyRegistry;
use crate::project_config::{CONFIG_FILE_NAME, ProjectConfig, parse_project_config};

/// Said when no turn came in that time.
const BUSY: &str = "the deck is still reading other repositories: try again later. Nothing was \
     started.";

/// How many sandboxes read at once; another reading waits for its turn.
const AT_ONCE: usize = 4;
static TURNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(AT_ONCE);

/// How many readings the deck remembers.
const REMEMBERED: usize = 32;
static KNOWN: Mutex<VecDeque<Arc<Known>>> = Mutex::new(VecDeque::new());

/// What of a repository a start needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum For {
    /// A team of its project file.
    Team,
    /// One agent, started with this command.
    Agent(String),
}

/// A repository at one commit.
#[derive(Debug, Clone)]
pub(crate) struct Known {
    /// Its canonical URL.
    pub url: String,
    /// The folder its agents start in.
    pub folder: Option<String>,
    pub read_for: For,
    pub contents: RepositoryContents,
    /// The project file at its top; `None` when it has none.
    pub config: Option<ProjectConfig>,
}

/// Read `source` for `read_for`: its branch's newest commit, and what the
/// deck compares there. Kept for [`recall`].
pub(crate) async fn read(
    registry: &Arc<AgentPtyRegistry>,
    source: &RepositorySource,
    read_for: For,
) -> Result<Arc<Known>, String> {
    let source = source.clone();
    let registry = Arc::clone(registry);
    // On a task of its own: a client that goes away meanwhile does not take
    // the deletion of the sandbox with it.
    let known = tokio::spawn(async move {
        let by = tokio::time::Instant::now() + READING_LIMIT;
        let _turn = tokio::time::timeout_at(by, TURNS.acquire())
            .await
            .map_err(|_| BUSY.to_string())?
            .map_err(|e| e.to_string())?;
        read_in_a_sandbox(&registry, &source, read_for, by).await
    })
    .await
    .map_err(|e| format!("reading the repository failed: {e}"))??;
    Ok(remember(known))
}

/// Keep `known` for [`recall`], in place of an earlier reading of the same.
pub(super) fn remember(known: Known) -> Arc<Known> {
    let known = Arc::new(known);
    let mut kept = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|one| {
        !one.is(
            &known.url,
            &known.contents.commit,
            &known.folder,
            &known.read_for,
        )
    });
    kept.push_back(Arc::clone(&known));
    while kept.len() > REMEMBERED {
        kept.pop_front();
    }
    known
}

/// What [`read`] found of the repository at `url` at `commit`, while the
/// deck remembers it.
pub(crate) fn recall(
    url: &str,
    commit: &str,
    folder: &Option<String>,
    read_for: &For,
) -> Option<Arc<Known>> {
    let kept = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    kept.iter()
        .find(|one| one.is(url, commit, folder, read_for))
        .cloned()
}

impl Known {
    fn is(&self, url: &str, commit: &str, folder: &Option<String>, read_for: &For) -> bool {
        self.url == url
            && self.contents.commit == commit
            && self.folder == *folder
            && self.read_for == *read_for
    }
}

async fn read_in_a_sandbox(
    registry: &Arc<AgentPtyRegistry>,
    source: &RepositorySource,
    read_for: For,
    by: tokio::time::Instant,
) -> Result<Known, String> {
    let (building, from) = (Arc::clone(registry), source.clone());
    let (launch, env) = tokio::task::spawn_blocking(move || building.place_reader(&from))
        .await
        .map_err(|e| e.to_string())??;
    let state = registry.cluster_state();
    let key = launch
        .saved_host()
        .map(|(_, key)| key.to_string())
        .ok_or("the sandbox to read the repository in has no key")?;
    let saved = match (&state, saved(&launch)) {
        (Some(state), Some(entry)) => state.save(entry).map_err(|e| {
            format!("the deck's actor map could not be written: {e}. Nothing was started.")
        }),
        _ => Ok(()),
    };
    let read = match saved {
        Ok(()) => tokio::time::timeout_at(by, ask(&launch, &key, &env, source, read_for))
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "it took longer than {} minutes",
                    READING_LIMIT.as_secs() / 60
                ))
            }),
        Err(why) => Err(why),
    };
    // Whatever came of it, the sandbox goes. One that could not be deleted
    // stays in the map, with the reason, and the next daemon tries again.
    let removed = tokio::task::spawn_blocking(move || launch.remove_host())
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    if let Some(state) = state {
        state.ended(&key, &removed);
    }
    read.map_err(|why| format!("the repository could not be read: {}", trust::shown(&why)))
}

async fn ask(
    launch: &RemoteLaunch,
    key: &str,
    env: &[(String, String)],
    source: &RepositorySource,
    read_for: For,
) -> Result<Known, String> {
    let checkout = launch.checkout().ok_or("no repository was named")?;
    let by = tokio::time::Instant::now() + FIRST_ATTACH_LIMIT;
    let mut reader = Reader::open(&launch.transport(), key, by).await?;
    // First which commit, and what its project file says; then the files the
    // commands named there make worth comparing, at that same commit.
    let mut question = RepositoryQuestion {
        url: checkout.url.clone(),
        branch: checkout.branch.clone(),
        folder: checkout.subdir.clone(),
        ..Default::default()
    };
    let first = reader.ask(env, question.clone()).await?;
    let config = first
        .config
        .as_deref()
        .map(|text| parse_project_config(text, std::path::Path::new(&checkout.name)))
        .transpose();
    let commands: Vec<String> = match (&read_for, &config) {
        (For::Agent(command), _) => vec![command.clone()],
        (For::Team, Ok(config)) => config
            .iter()
            .flat_map(|config| &config.orchestrations)
            .flat_map(|team| &team.roles)
            .map(|role| role.command.clone())
            .collect(),
        (For::Team, Err(why)) => {
            let text = first.config.as_deref().unwrap_or_default();
            return Err(format!(
                "its {CONFIG_FILE_NAME} is not valid{}: run `dot-agent-deck validate` on it",
                place(text, why)
            ));
        }
    };
    // The host named the default branch, and clients are told it.
    let named = RepositorySource {
        branch: first.branch.clone(),
        ..source.clone()
    };
    named.checkout()?;
    question.branch = first.branch;
    question.commit = Some(first.commit);
    question.wanted = trust::wanted(
        commands.iter().map(String::as_str),
        checkout.subdir.as_deref(),
    );
    let contents = reader.ask(env, question).await?;
    Ok(Known {
        url: source
            .canonical()
            .ok_or("its URL is not one the deck takes")?,
        folder: checkout.subdir.clone(),
        read_for,
        contents,
        config: config.unwrap_or_default(),
    })
}

/// Where in `text` it is not valid, for a person. Its own words repeat the
/// line, which can hold anything.
fn place(text: &str, why: &toml::de::Error) -> String {
    let before = why.span().and_then(|span| text.get(..span.start));
    before.map_or_else(String::new, |before| {
        format!(" at line {}", before.matches('\n').count() + 1)
    })
}

/// The actor map's entry for the sandbox of `launch`: one never started.
fn saved(launch: &RemoteLaunch) -> Option<SavedAgent> {
    let (host, key) = launch.saved_host()?;
    Some(SavedAgent {
        agent_id: "that read a repository".to_string(),
        capability: String::new(),
        command: None,
        cwd: None,
        display_name: None,
        rows: 0,
        cols: 0,
        env: Vec::new(),
        tab_membership: None,
        agent_type: None,
        authoring_kind: None,
        work_id: None,
        host: host.clone(),
        session_key: key.to_string(),
        boot_id: None,
        generation: 0,
        started: false,
        not_deleted: None,
        closing: false,
        failed: None,
        run: None,
        checkout: None,
        approved: None,
        size: Default::default(),
        allowed: Vec::new(),
        credentials: launch.access().unwrap_or_default(),
        status: None,
        unconfirmed: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::cluster_state::{ClusterState, SavedHost};
    use super::super::repository::READING_CLIENT_LIMIT;
    use super::*;
    use crate::agent_link::frame::{Frame, Hello, HostState, LinkError, RepositoryReply};
    use crate::agent_link::session;
    use crate::agent_link::transport::{BoxFuture, LinkIo, LinkTransport, Metered};
    use spec::spec;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Answer = fn(&RepositoryQuestion) -> Result<RepositoryContents, String>;

    /// A host in memory, which answers each question with `answer` and never
    /// starts an agent; with no `answer`, one that never answers.
    #[derive(Debug, Clone)]
    struct Host {
        reads: bool,
        /// The error code it refuses the connection with.
        refuses: Option<&'static str>,
        dialled: Arc<Mutex<usize>>,
        answer: Option<Answer>,
        asked: Arc<Mutex<Vec<RepositoryQuestion>>>,
    }

    impl Host {
        fn new(answer: Option<Answer>) -> Self {
            Self {
                reads: true,
                refuses: None,
                dialled: Arc::default(),
                answer,
                asked: Arc::default(),
            }
        }

        async fn serve(self, io: tokio::io::DuplexStream) {
            let mut ws = tokio_tungstenite::accept_async(Metered::new(io))
                .await
                .unwrap();
            assert!(matches!(session::recv(&mut ws).await, Ok(Frame::Attach(_))));
            *self.dialled.lock().unwrap() += 1;
            if let Some(code) = self.refuses {
                let refused = Frame::Error(LinkError {
                    code: code.into(),
                    message: "this agent host speaks link 0".into(),
                });
                session::send(&mut ws, &refused).await.unwrap();
                return;
            }
            let hello = Frame::Hello(Hello {
                link: crate::agent_link::frame::LINK_VERSION,
                host_version: "1".into(),
                boot_id: "b".into(),
                state: HostState::Empty,
                generation: 0,
                out_head: 0,
                out_tail: 0,
                in_applied: 0,
                input: None,
                ran: None,
                reads_repositories: self.reads,
            });
            session::send(&mut ws, &hello).await.unwrap();
            while let Ok(frame) = session::recv(&mut ws).await {
                let Frame::Repository(ask) = frame else {
                    panic!("only a repository is asked for: {frame:?}");
                };
                self.asked.lock().unwrap().push(ask.question.clone());
                let Some(answer) = self.answer else { continue };
                let (contents, error) = match answer(&ask.question) {
                    Ok(contents) => (Some(contents), None),
                    Err(why) => (None, Some(why)),
                };
                let reply = RepositoryReply {
                    req: ask.req,
                    contents,
                    error,
                };
                session::send(&mut ws, &Frame::RepositoryReply(reply))
                    .await
                    .unwrap();
            }
        }
    }

    impl LinkTransport for Host {
        fn dial(&self) -> BoxFuture<'_, std::io::Result<Box<dyn LinkIo>>> {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            tokio::spawn(self.clone().serve(theirs));
            Box::pin(async move { Ok(Box::new(ours) as Box<dyn LinkIo>) })
        }

        fn describe(&self) -> String {
            "memory".into()
        }
    }

    struct Deck {
        _dir: tempfile::TempDir,
        registry: Arc<AgentPtyRegistry>,
        state: Arc<ClusterState>,
        deleted: Arc<AtomicBool>,
        /// How the sandbox stood in the actor map while it was there.
        seen: Arc<Mutex<Vec<SavedAgent>>>,
    }

    /// A deck whose next sandbox is `host`, which its deletion ends or, with
    /// `refuses`, does not.
    fn deck(host: &Host, refuses: bool) -> Deck {
        let dir = crate::test_temp::tempdir().unwrap();
        let state = ClusterState::open(&dir.path().join("state")).unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        registry.set_cluster_state(Arc::clone(&state));
        let (deleted, seen) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let (gone, map, saw) = (Arc::clone(&deleted), Arc::clone(&state), Arc::clone(&seen));
        let launch = RemoteLaunch::new_checked(
            Arc::new(host.clone()),
            false,
            None,
            Box::new(move || {
                *Mutex::lock(&saw).unwrap() = map.agents();
                gone.store(true, Ordering::SeqCst);
                if refuses {
                    Err("Substrate said no".into())
                } else {
                    Ok(())
                }
            }),
        )
        .with_session_key("k".repeat(64))
        .with_saved_host(SavedHost::Actor { name: "a-1".into() })
        .with_checkout(source(None).checkout().unwrap());
        registry.run_next_agent_on(launch);
        Deck {
            _dir: dir,
            registry,
            state,
            deleted,
            seen,
        }
    }

    fn source(branch: Option<&str>) -> RepositorySource {
        RepositorySource {
            url: "git@github.com:Acme/Widgets.git".into(),
            branch: branch.map(str::to_string),
            subdirectory: None,
            ..Default::default()
        }
    }

    const CONFIG: &str = r#"
        [[orchestrations]]
        name = "feature"
        [[orchestrations.roles]]
        name = "lead"
        command = "claude --settings ci/lead.json"
        start = true
        [[orchestrations.roles]]
        name = "coder"
        command = "codex"
    "#;

    fn answers(question: &RepositoryQuestion) -> Result<RepositoryContents, String> {
        Ok(RepositoryContents {
            branch: Some("main".into()),
            commit: "c".repeat(40),
            config: Some(CONFIG.into()),
            tree: String::new(),
            files: question
                .wanted
                .paths
                .iter()
                .map(|path| (path.clone(), "x".into()))
                .collect(),
        })
    }

    /// Scenario: A repository is read for a team. One sandbox is asked twice: for the branch's commit and its project file, then, at that same commit, for the files its roles' commands name. It was in the deck's actor map as never started while it existed, and is deleted and forgotten afterwards; what it said is remembered under the repository's canonical URL.
    #[spec("substrate/trust/005")]
    #[tokio::test]
    async fn trust_005_a_repository_is_read_in_a_sandbox_that_is_then_deleted() {
        let host = Host::new(Some(answers));
        let deck = deck(&host, false);
        let known = read(&deck.registry, &source(None), For::Team)
            .await
            .unwrap();
        assert_eq!(known.url, "https://github.com/acme/widgets");
        assert_eq!(
            known.config.as_ref().unwrap().orchestrations[0].name,
            "feature"
        );
        assert!(known.contents.files.contains_key("ci/lead.json"));
        let asked = host.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].url, "https://github.com/acme/widgets.git");
        assert_eq!(asked[0].commit, None);
        assert_eq!(asked[1].commit, Some("c".repeat(40)));

        assert!(deck.deleted.load(Ordering::SeqCst));
        let seen = deck.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "it was in the map while it was there");
        assert!(!seen[0].started, "so the next daemon would delete it");
        assert!(deck.state.agents().is_empty());

        let commit = "c".repeat(40);
        assert!(recall(&known.url, &commit, &None, &For::Team).is_some());
        assert!(recall(&known.url, &"d".repeat(40), &None, &For::Team).is_none());
        assert!(recall(&known.url, &commit, &None, &For::Agent("pi".into())).is_none());
    }

    /// Scenario: A reading fails: git's own error, a project file that is not valid, and a host too old to read a repository. Each says why, and each time the sandbox is deleted and forgotten.
    #[spec("substrate/trust/005")]
    #[tokio::test]
    async fn trust_005_a_reading_that_fails_deletes_its_sandbox_too() {
        let mut old = Host::new(None);
        old.reads = false;
        for (host, said) in [
            (
                Host::new(Some(|_| Err("fatal: repository not found".into()))),
                "repository not found",
            ),
            (
                Host::new(Some(|_| {
                    Ok(RepositoryContents {
                        config: Some("[[orchestrations".into()),
                        ..Default::default()
                    })
                })),
                "is not valid at line 1",
            ),
            (old, "Upgrade the deck"),
        ] {
            let deck = deck(&host, false);
            let why = read(&deck.registry, &source(None), For::Team)
                .await
                .unwrap_err();
            assert!(why.contains(said), "{why}");
            assert!(deck.deleted.load(Ordering::SeqCst), "{said}");
            assert!(deck.state.agents().is_empty(), "{said}");
        }
    }

    /// Scenario: A repository's project file is not valid at a line that holds what looks like a token, and another reading fails with git's words around one. Each answer says what is wrong, the first one where, and neither repeats the token or a colour code beside it.
    #[spec("substrate/trust/005")]
    #[tokio::test]
    async fn trust_005_what_a_failed_reading_says_repeats_no_value() {
        const TOKEN: &str = "ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        for (answer, said) in [
            (
                (|_| {
                    Ok(RepositoryContents {
                        config: Some(format!("# one\norchestrations = \"\x1b[31m{TOKEN}\"")),
                        ..Default::default()
                    })
                }) as Answer,
                "at line 2",
            ),
            (
                |_| Err(format!("fatal: \x1b[31mred {TOKEN} is not there")),
                "is not there",
            ),
        ] {
            let deck = deck(&Host::new(Some(answer)), false);
            let why = read(&deck.registry, &source(None), For::Team)
                .await
                .unwrap_err();
            assert!(why.contains(said), "{why}");
            assert!(!why.contains(TOKEN) && !why.contains('\x1b'), "{why}");
        }
    }

    /// Scenario: A host takes the question and never answers. Once the time a reading may take has passed, it fails saying so, and its sandbox is deleted.
    #[spec("substrate/trust/005")]
    #[tokio::test(start_paused = true)]
    async fn trust_005_a_reading_that_takes_too_long_deletes_its_sandbox_too() {
        let deck = deck(&Host::new(None), false);
        let asked = tokio::time::Instant::now();
        let why = read(&deck.registry, &source(None), For::Team)
            .await
            .unwrap_err();
        assert!(why.contains("longer than 10 minutes"), "{why}");
        assert!(asked.elapsed() < READING_CLIENT_LIMIT);
        assert!(deck.deleted.load(Ordering::SeqCst));
        assert!(deck.state.agents().is_empty());
    }

    /// Scenario: The deck already reads as many repositories as it does at once. Another reading waits for its turn, and when none comes it says so while the clients still wait for it, having made no sandbox.
    #[spec("substrate/trust/005")]
    #[tokio::test(start_paused = true)]
    async fn trust_005_a_reading_whose_turn_never_comes_says_so_in_time() {
        let host = Host::new(Some(answers));
        let deck = deck(&host, false);
        let _all = TURNS.acquire_many(AT_ONCE as u32).await.unwrap();
        let asked = tokio::time::Instant::now();
        let why = read(&deck.registry, &source(None), For::Team)
            .await
            .unwrap_err();
        assert!(why.contains("still reading other repositories"), "{why}");
        assert!(asked.elapsed() < READING_CLIENT_LIMIT);
        assert_eq!(*host.dialled.lock().unwrap(), 0);
    }

    /// Scenario: The agent image's host speaks another version of the link. The reading stops at the first answer, says the image has to be rebuilt, and its sandbox is deleted; a host that refuses for another reason is asked again.
    #[spec("substrate/trust/005")]
    #[tokio::test(start_paused = true)]
    async fn trust_005_an_image_of_another_link_version_is_not_asked_again() {
        for (code, once, said) in [
            (
                LinkError::INCOMPATIBLE,
                true,
                "(this agent host speaks link 0): rebuild the image",
            ),
            ("busy", false, "could not be reached"),
        ] {
            let mut host = Host::new(None);
            host.refuses = Some(code);
            let deck = deck(&host, false);
            let why = read(&deck.registry, &source(None), For::Team)
                .await
                .unwrap_err();
            assert!(why.contains(said), "{why}");
            assert_eq!(*host.dialled.lock().unwrap() == 1, once, "{code}");
            assert!(deck.deleted.load(Ordering::SeqCst));
        }
    }

    /// Scenario: Substrate refuses to delete the sandbox a repository was read in. What was read is still used, and the sandbox stays in the actor map with the reason, so the next daemon deletes it.
    #[spec("substrate/trust/005")]
    #[tokio::test]
    async fn trust_005_a_sandbox_that_could_not_be_deleted_is_left_for_the_next_daemon() {
        let deck = deck(&Host::new(Some(answers)), true);
        read(&deck.registry, &source(None), For::Team)
            .await
            .unwrap();
        let left = deck.state.agents();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].not_deleted.as_deref(), Some("Substrate said no"));
        let mut removed = 0;
        crate::agent_pty::adopt_or_remove(
            &deck.state,
            |_| {
                removed += 1;
                Ok(())
            },
            |_| panic!("no agent runs there"),
        );
        assert_eq!(removed, 1);
        assert!(deck.state.agents().is_empty());
    }
}

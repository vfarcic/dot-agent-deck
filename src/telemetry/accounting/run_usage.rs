//! PRD #1858: one live run's usage readers, from the run's start to its end.
//!
//! The run tracker holds one [`RunUsage`] per open run. It learns where the
//! run's usage record is from what the deck already knows — the directories
//! an agent keeps its records in ([`UsageDirs`], resolved as the run is
//! prepared), the session id and working directory on Claude Code's events,
//! the rollout path on Codex's — opens a reader once the record is there,
//! polls it, and when the run ends drains it and turns what it read into the
//! run's record ([`RunUsage::finish`]).
//!
//! A [`RunUsage`] is a shared handle, so the reading happens outside the
//! tracker's lock: under it, [`RunUsage::observe`] only notes a session in a
//! list of its own, and the tracker hands out handles for the exporter to
//! [`poll`](RunUsage::poll) and [`finish`](RunUsage::finish) after it has let
//! go. A poll and a finish of one run wait for each other, never for the
//! tracker.
//!
//! Nothing here logs, and nothing it holds reaches a span but the record's
//! export ([`super::run_attributes`]): a path, a session id or a working
//! directory stays in this struct and is dropped with it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::event::{AgentEvent, AgentType};

use super::claude::{ClaudeTranscriptReader, Observed, combine_transcripts};
use super::locate::{self, TrustedDir};
use super::usage_file::{UsageAgent, UsageFileReader, UsageFileSummary};
use super::{
    AgentTurnEnd, AgentUsage, CodexUsageReader, Field, Ident, JsonlReader, LineSummary, RunExport,
    RunIdentity, RunRecord, Unavailable, UsageSource, combine_sessions, command_termination,
    from_claude, from_codex, no_usage_channel, run_attributes, usage_source, usage_unavailable,
};
use crate::codex_rollout_tail::CODEX_TRANSCRIPT_PATH_METADATA_KEY;
use crate::telemetry::tracker::EndReason;

/// The most agent sessions — Claude Code transcripts, Codex rollouts — one
/// run reads. A session past it is not read, and the run's usage is
/// [`Unavailable::Incomplete`].
pub const MAX_SESSIONS: usize = 16;

/// How many polls draining a run at its end may take, at most, each within
/// the reader's own byte budget. A record with more left unread than that is
/// [`Unavailable::Incomplete`], not the part that was read.
pub const MAX_DRAIN_POLLS: usize = 16;

/// Where a run's agent keeps its usage record, resolved from the run's
/// environment as it is prepared.
#[derive(Debug, Clone, Default)]
pub struct UsageDirs {
    /// Claude Code's configuration directory ([`locate::claude_config_dir`]),
    /// opened as a [`TrustedDir`] once it is there.
    pub claude_config: Option<PathBuf>,
    /// Codex's home ([`locate::codex_home`]); its `sessions` directory is
    /// opened as a [`TrustedDir`] once it is there.
    pub codex_home: Option<PathBuf>,
    /// The deck's usage file for the run, which the deck removes once the
    /// run has been read.
    pub usage_file: Option<UsageFile>,
    /// PRD #1858: where an agent started inside this run's agent keeps its
    /// usage record, for that agent's own run.
    pub nested: Option<NestedDirs>,
}

/// PRD #1858: where an agent started inside a run's agent, in that run's
/// environment, keeps its usage record: whichever agent it turns out to be.
#[derive(Debug, Clone, Default)]
pub struct NestedDirs {
    /// Claude Code's configuration directory.
    pub claude_config: Option<PathBuf>,
    /// Codex's home.
    pub codex_home: Option<PathBuf>,
    /// The deck's usage directory and the daemon's lease, under which the
    /// launch shim makes a nested Pi's or OpenCode's usage file
    /// ([`crate::telemetry::nested::make_usage_file`]).
    pub usage: Option<(TrustedDir, String)>,
}

impl NestedDirs {
    /// Where nested run `run_id` of agent `agent` keeps its usage record. Its
    /// usage file is the one the shim makes under the daemon's lease; when
    /// the shim could not make it, reading it finds nothing, and the run's
    /// usage is `not_recorded`.
    pub fn for_run(&self, agent: &AgentType, run_id: &str) -> UsageDirs {
        let mut dirs = UsageDirs::default();
        match usage_source(agent) {
            UsageSource::ClaudeTranscript => dirs.claude_config = self.claude_config.clone(),
            UsageSource::CodexRollout => dirs.codex_home = self.codex_home.clone(),
            UsageSource::UsageFile => {
                dirs.usage_file = self.usage.as_ref().and_then(|(dir, lease)| {
                    Some(UsageFile {
                        dir: dir.clone(),
                        name: locate::usage_file_name(run_id, lease)?,
                    })
                });
            }
            UsageSource::NoChannel => {}
        }
        // A run nested in the nested run finds its record the same way.
        dirs.nested = Some(self.clone());
        dirs
    }
}

/// A run's usage file: `name` in the deck's usage directory `dir`.
#[derive(Debug, Clone)]
pub struct UsageFile {
    pub dir: TrustedDir,
    pub name: String,
}

/// The sessions a run's events named, in the order it saw them. Kept apart
/// from the readers so that noting one never waits for a read.
#[derive(Default)]
struct Inbox {
    /// Claude Code: session id and working directory.
    claude: Vec<(String, Option<String>)>,
    /// Codex: the rollout path its hook reported.
    codex: Vec<String>,
    /// More sessions than [`MAX_SESSIONS`] were seen.
    lost: bool,
}

/// One session's reader, once its record is located (and admitted).
struct Session<S> {
    reader: Option<JsonlReader<S>>,
    /// The last poll could not open or read the record.
    failed: bool,
}

impl<S> Default for Session<S> {
    fn default() -> Self {
        Session {
            reader: None,
            failed: false,
        }
    }
}

impl<S: LineSummary> Session<S> {
    fn poll(&mut self) {
        if let Some(reader) = &mut self.reader {
            self.failed = reader.poll().is_err();
        }
    }

    /// Whether the record was read: found, and readable at the last poll.
    fn read(&self) -> Option<&JsonlReader<S>> {
        self.reader.as_ref().filter(|_| !self.failed)
    }

    /// Whether the record was read from, then could not be: what was read
    /// is a part of it.
    fn cut_short(&self) -> bool {
        self.failed
            && self
                .reader
                .as_ref()
                .is_some_and(|r| r.stats().bytes_read > 0)
    }
}

#[derive(Default)]
struct Readers {
    claude_root: Option<TrustedDir>,
    codex_sessions: Option<TrustedDir>,
    claude: Vec<Session<super::claude::ClaudeTranscriptSummary>>,
    codex: Vec<Session<super::CodexRolloutSummary>>,
    usage_file: Session<UsageFileSummary>,
}

struct Inner {
    source: UsageSource,
    agent: AgentType,
    dirs: UsageDirs,
    /// When the run began, in nanoseconds since the Unix epoch.
    started: u64,
    inbox: Mutex<Inbox>,
    readers: Mutex<Readers>,
    /// Test seam: [`RunUsage::finish`] panics, as a reader with a bug would.
    #[cfg(test)]
    panic_in_finish: std::sync::atomic::AtomicBool,
}

/// See the module docs. Cheap to clone: a clone is the same run's.
#[derive(Clone)]
pub struct RunUsage {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// The export of run `run_id` of `agent`, ended as `end`, from its usage.
fn export(
    run_id: &str,
    agent: &AgentType,
    usage: AgentUsage,
    end: EndReason,
    exit_code: Option<i32>,
) -> RunExport {
    let identity = RunIdentity::new(
        Ident::new(run_id).unwrap_or_else(|| Ident::new("unknown").expect("an identifier")),
        Ident::new(crate::telemetry::tracker::agent_name(agent))
            .expect("an agent name is an identifier"),
    );
    let mut record = RunRecord::new(identity, usage, Some(end));
    if *agent == AgentType::None {
        record.termination = command_termination(Some(end), exit_code);
    }
    run_attributes(&record)
}

/// The part of a run's usage that a session whose record was observed but
/// not read stands for — unknown, never nothing: not recorded, or
/// incomplete when the record was read from before it could not be.
fn unread_session(cut_short: bool) -> AgentUsage {
    let reason = if cut_short {
        Unavailable::Incomplete
    } else {
        Unavailable::NotRecorded
    };
    AgentUsage {
        models: usage_unavailable(reason),
        quota: Field::Unavailable(reason),
        last_turn: Some(AgentTurnEnd::Unknown),
    }
}

impl RunUsage {
    pub fn new(agent: &AgentType, dirs: UsageDirs, started: u64) -> Self {
        let source = usage_source(agent);
        let mut readers = Readers::default();
        if source == UsageSource::UsageFile
            && let Some(file) = &dirs.usage_file
        {
            readers.usage_file.reader = Some(UsageFileReader::beneath(
                file.dir.clone(),
                PathBuf::from(&file.name),
            ));
        }
        RunUsage {
            inner: Arc::new(Inner {
                source,
                agent: agent.clone(),
                dirs,
                started,
                inbox: Mutex::new(Inbox::default()),
                readers: Mutex::new(readers),
                #[cfg(test)]
                panic_in_finish: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }

    /// PRD #1858: nested run `run_id` of `agent`, started inside this run's
    /// agent, got no run of its own (past the per-pane cap, or under a parent
    /// the deck no longer has open). A Claude Code or Codex session is then
    /// read for this run as its events arrive. A Pi or OpenCode was given a
    /// usage file of its own, which nothing will read: it is removed, so the
    /// agent's later lines are skipped, and when this run is the same agent,
    /// whose replies it would otherwise have counted, its usage is
    /// incomplete.
    pub fn lose_nested(&self, agent: &AgentType, run_id: &str) {
        if usage_source(agent) != UsageSource::UsageFile {
            return;
        }
        if let Some(dirs) = self.nested_dirs(agent, run_id)
            && let Some(file) = &dirs.usage_file
        {
            file.dir.remove(Path::new(&file.name).as_os_str());
        }
        if self.inner.agent == *agent {
            lock(&self.inner.inbox).lost = true;
        }
    }

    /// PRD #1858: where nested run `run_id` of agent `agent`, started inside
    /// this run's agent, keeps its usage record; `None` when this run was
    /// prepared with no place for one.
    pub fn nested_dirs(&self, agent: &AgentType, run_id: &str) -> Option<UsageDirs> {
        self.inner
            .dirs
            .nested
            .as_ref()
            .map(|nested| nested.for_run(agent, run_id))
    }

    /// An event of the run: a Claude Code event names its session and
    /// working directory, a Codex event its rollout. Reads nothing. An event
    /// the deck made itself for the pane's card names no session of the
    /// agent's and is passed over.
    pub fn observe(&self, event: &AgentEvent) {
        let inner = &self.inner;
        if deck_made(event) {
            return;
        }
        match inner.source {
            UsageSource::ClaudeTranscript if event.agent_type == AgentType::ClaudeCode => {
                let id = event.session_id.as_str();
                if !locate::admissible_session_id(id) {
                    return;
                }
                let mut inbox = lock(&inner.inbox);
                if inbox.claude.iter().any(|(s, _)| s == id) {
                    return;
                }
                if inbox.claude.len() >= MAX_SESSIONS {
                    inbox.lost = true;
                    return;
                }
                inbox.claude.push((id.to_string(), event.cwd.clone()));
            }
            UsageSource::CodexRollout => {
                let Some(reported) = event.metadata.get(CODEX_TRANSCRIPT_PATH_METADATA_KEY) else {
                    return;
                };
                let mut inbox = lock(&inner.inbox);
                if inbox.codex.iter().any(|s| s == reported) {
                    return;
                }
                if inbox.codex.len() >= MAX_SESSIONS {
                    inbox.lost = true;
                    return;
                }
                inbox.codex.push(reported.clone());
            }
            _ => {}
        }
    }

    /// Hold the run's readers, as a poll or a finish reading a slow disk
    /// would, until the returned guard is dropped.
    #[cfg(test)]
    pub(crate) fn hold_readers(&self) -> impl Sized + '_ {
        lock(&self.inner.readers)
    }

    /// Make [`Self::finish`] panic once it holds the readers.
    #[cfg(test)]
    pub(crate) fn panic_in_finish(&self) {
        self.inner
            .panic_in_finish
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the run has a usage record to read: not when the deck has no
    /// usage channel for its agent ([`UsageSource::NoChannel`]), whose
    /// [`Self::finish`] reads nothing and waits for nothing.
    pub fn reads(&self) -> bool {
        self.inner.source != UsageSource::NoChannel
    }

    /// Read what each record gained since the last poll, locating the ones
    /// not found yet where their directory name says. Blocks on file reads:
    /// call it outside the tracker's lock.
    pub fn poll(&self) {
        let mut readers = lock(&self.inner.readers);
        self.poll_with(&mut readers, false);
    }

    fn poll_with(&self, readers: &mut Readers, search: bool) {
        let inner = &*self.inner;
        let (claude, codex) = {
            let inbox = lock(&inner.inbox);
            (
                inbox.claude[readers.claude.len()..].to_vec(),
                inbox.codex[readers.codex.len()..].to_vec(),
            )
        };
        readers
            .claude
            .extend(claude.iter().map(|_| Session::default()));
        readers
            .codex
            .extend(codex.iter().map(|_| Session::default()));
        if let Some(config) = inner.dirs.claude_config.as_deref() {
            if readers.claude_root.is_none() && !readers.claude.is_empty() {
                readers.claude_root = TrustedDir::open(config);
            }
            let inbox = lock(&inner.inbox);
            let observed = inbox.claude.clone();
            drop(inbox);
            if let Some(root) = &readers.claude_root {
                for (s, (id, cwd)) in readers.claude.iter_mut().zip(&observed) {
                    if s.reader.is_none()
                        && let Some(rel) =
                            locate::claude_transcript(root, cwd.as_deref(), id, search)
                    {
                        let mut reader = ClaudeTranscriptReader::beneath(root.clone(), rel);
                        reader.summary_mut().set_run_start(inner.started);
                        s.reader = Some(reader);
                    }
                    s.poll();
                    if let Some(reader) = &mut s.reader {
                        let born = reader.born();
                        reader.summary_mut().note_birth(born);
                    }
                }
            }
        }
        if let Some(home) = inner.dirs.codex_home.as_deref() {
            let sessions = home.join("sessions");
            if readers.codex_sessions.is_none() && !readers.codex.is_empty() {
                readers.codex_sessions = TrustedDir::open(&sessions);
            }
            let reported = lock(&inner.inbox).codex.clone();
            if let Some(root) = &readers.codex_sessions {
                for (s, reported) in readers.codex.iter_mut().zip(&reported) {
                    if s.reader.is_none()
                        && let Some(rel) = locate::admit_codex_rollout(reported, &sessions, root)
                    {
                        // A rollout is one Codex session's, and a resumed one
                        // is a new rollout, so it has no baseline to seal.
                        s.reader = Some(CodexUsageReader::beneath(root.clone(), rel));
                    }
                    s.poll();
                }
            }
        }
        readers.usage_file.poll();
    }

    /// The run's record, once it has ended as `end` (with `exit_code`, when
    /// the deck has one): every reader drained first, at most
    /// [`MAX_DRAIN_POLLS`] polls each. The deck's usage file is removed.
    /// Blocks on file reads: call it outside the tracker's lock. A run with
    /// nothing to read ([`Self::reads`]) is given its record at once, without
    /// waiting for its readers, which hold nothing.
    pub fn finish(self, run_id: &str, end: EndReason, exit_code: Option<i32>) -> RunExport {
        if !self.reads() {
            return export(
                run_id,
                &self.inner.agent,
                no_usage_channel(),
                end,
                exit_code,
            );
        }
        self.drain(run_id, end, exit_code)
    }

    /// [`Self::finish`] by reading: the readers held, every one drained.
    fn drain(self, run_id: &str, end: EndReason, exit_code: Option<i32>) -> RunExport {
        let inner = &*self.inner;
        let mut readers = lock(&inner.readers);
        #[cfg(test)]
        if inner
            .panic_in_finish
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            panic!("a reader failed");
        }
        self.poll_with(&mut readers, true);
        for _ in 1..MAX_DRAIN_POLLS {
            if !readers.backlogged() {
                break;
            }
            self.poll_with(&mut readers, false);
        }
        let mut usage = self.usage(&readers);
        let lost = lock(&inner.inbox).lost;
        if readers.backlogged() || lost || readers.unfinished() {
            // Records were left unread — a session past the cap, a backlog
            // the drain did not reach, a line cut off — and any of them may
            // have been the run's last turn or a later allowance sample.
            usage.models = usage_unavailable(Unavailable::Incomplete);
            usage.last_turn = Some(AgentTurnEnd::Unknown);
            if !matches!(usage.quota, Field::Unavailable(Unavailable::NoChannel)) {
                usage.quota = Field::Unavailable(Unavailable::Incomplete);
            }
        }
        if let Some(file) = &inner.dirs.usage_file {
            file.dir.remove(Path::new(&file.name).as_os_str());
        }
        drop(readers);
        export(run_id, &inner.agent, usage, end, exit_code)
    }

    /// [`Self::finish`], unless it panics — a bug in a reader — and then the
    /// run's record with its usage [`Unavailable::Incomplete`] and its last
    /// turn unknown, so the run's span is still sent. Its usage file is then
    /// left for the next daemon's cleanup. Only a panic that unwinds is
    /// caught.
    pub fn finish_or_incomplete(
        self,
        run_id: &str,
        end: EndReason,
        exit_code: Option<i32>,
    ) -> RunExport {
        let agent = self.inner.agent.clone();
        let finish = std::panic::AssertUnwindSafe(|| self.finish(run_id, end, exit_code));
        std::panic::catch_unwind(finish).unwrap_or_else(|_| {
            tracing::warn!("reading a run's usage failed; its usage is sent as incomplete");
            let usage = AgentUsage {
                models: usage_unavailable(Unavailable::Incomplete),
                quota: Field::Unavailable(Unavailable::Incomplete),
                last_turn: Some(AgentTurnEnd::Unknown),
            };
            export(run_id, &agent, usage, end, exit_code)
        })
    }

    /// The agent's usage from what the readers read. A session whose record
    /// was observed but could not be read stands for an unknown part of the
    /// run, which makes its total incomplete, unless what was read of a
    /// Claude Code transcript carries a running total that a later one the
    /// run read carries too ([`combine_transcripts`]). With no session read
    /// at all, the usage is not recorded.
    fn usage(&self, readers: &Readers) -> AgentUsage {
        let inner = &*self.inner;
        match inner.source {
            UsageSource::NoChannel => no_usage_channel(),
            UsageSource::ClaudeTranscript => {
                if readers.claude.is_empty() {
                    return from_claude(None);
                }
                let observed: Vec<Observed> = readers
                    .claude
                    .iter()
                    .map(|s| Observed {
                        summary: s.reader.as_ref().map(JsonlReader::summary),
                        read: s.read().is_some(),
                        cut_short: s.cut_short(),
                    })
                    .collect();
                combine_transcripts(&observed)
            }
            UsageSource::CodexRollout => {
                if readers.codex.is_empty() {
                    return from_codex(&super::CodexRolloutSummary::default());
                }
                let unread = readers.codex.iter().any(|s| s.read().is_none());
                let mut usage = combine_sessions(
                    readers
                        .codex
                        .iter()
                        .map(|s| {
                            s.read().map_or_else(
                                || unread_session(s.cut_short()),
                                |r| from_codex(r.summary()),
                            )
                        })
                        .collect(),
                );
                if unread && usage.quota.value().is_some() {
                    // The unread rollout's samples of the window are missing.
                    usage.quota = Field::Unavailable(Unavailable::Incomplete);
                }
                usage
            }
            UsageSource::UsageFile => {
                let agent = match inner.agent {
                    AgentType::OpenCode => UsageAgent::OpenCode,
                    _ => UsageAgent::Pi,
                };
                let file = &readers.usage_file;
                let mut usage = match &file.reader {
                    Some(reader) => reader.summary().usage(agent),
                    None => UsageFileSummary::default().usage(agent),
                };
                let read_any = file
                    .reader
                    .as_ref()
                    .is_some_and(|r| r.stats().bytes_read > 0);
                if file.failed && read_any {
                    // It was read, then could not be: the rest is unknown.
                    usage.models = usage_unavailable(Unavailable::Incomplete);
                    usage.last_turn = Some(AgentTurnEnd::Unknown);
                }
                usage
            }
        }
    }
}

/// Whether `event` is one the deck made for a pane's card rather than one
/// the agent reported: it is filed under the pane's placeholder key, not a
/// session of the agent's ([`crate::state::placeholder_session_id`]).
fn deck_made(event: &AgentEvent) -> bool {
    event
        .pane_id
        .as_deref()
        .is_some_and(|pane| event.session_id == crate::state::placeholder_session_id(pane))
}

impl Readers {
    fn readers(&self) -> impl Iterator<Item = (u64, bool)> + '_ {
        let claude = self.claude.iter().filter_map(|s| s.reader.as_ref());
        let codex = self.codex.iter().filter_map(|s| s.reader.as_ref());
        claude
            .map(|r| (r.stats().backlog, r.unfinished_line()))
            .chain(codex.map(|r| (r.stats().backlog, r.unfinished_line())))
            .chain(
                self.usage_file
                    .reader
                    .iter()
                    .map(|r| (r.stats().backlog, r.unfinished_line())),
            )
    }

    fn backlogged(&self) -> bool {
        self.readers().any(|(backlog, _)| backlog > 0)
    }

    /// A reader holds the start of a record whose line never ended.
    fn unfinished(&self) -> bool {
        self.readers().any(|(_, unfinished)| unfinished)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventType;
    use crate::telemetry::span::AttrValue;
    use std::collections::HashMap;
    use std::io::Write as _;

    fn exported(export: &RunExport) -> HashMap<&'static str, AttrValue> {
        export
            .run
            .iter()
            .map(|a| (a.key().as_str(), a.value().clone()))
            .collect()
    }

    fn int(n: i64) -> AttrValue {
        AttrValue::Int(n)
    }

    fn text(s: &str) -> AttrValue {
        AttrValue::Str(s.to_string())
    }

    fn claude_event(session: &str, cwd: &str) -> AgentEvent {
        let mut event = crate::telemetry::tracker::tests::event("p", EventType::Thinking);
        event.session_id = session.to_string();
        event.cwd = Some(cwd.to_string());
        event
    }

    fn codex_event(path: &Path) -> AgentEvent {
        let mut event = crate::telemetry::tracker::tests::event("p", EventType::Thinking);
        event.metadata.insert(
            CODEX_TRANSCRIPT_PATH_METADATA_KEY.to_string(),
            path.to_string_lossy().into_owned(),
        );
        event
    }

    fn append(path: &Path, lines: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
    }

    fn claude_dirs(config: &Path) -> UsageDirs {
        UsageDirs {
            claude_config: Some(config.to_path_buf()),
            ..UsageDirs::default()
        }
    }

    fn codex_dirs(home: &Path) -> UsageDirs {
        UsageDirs {
            codex_home: Some(home.to_path_buf()),
            ..UsageDirs::default()
        }
    }

    fn usage_file_dirs(dir: &Path, name: &str) -> UsageDirs {
        UsageDirs {
            usage_file: Some(UsageFile {
                dir: TrustedDir::open(dir).unwrap(),
                name: name.to_string(),
            }),
            ..UsageDirs::default()
        }
    }

    const COST_STATE: &str = r#"{"type":"cost-state","totalCostUSD":0.0123,"startTime":1790000000000,"modelUsage":{"claude-haiku-5-5":{"inputTokens":10,"outputTokens":20,"cacheReadInputTokens":300,"cacheCreationInputTokens":40,"costUSD":0.0123}},"hasUnknownModelCost":false}"#;

    /// A cost-state as [`COST_STATE`], with another input count, cost and
    /// total start.
    fn cost_state(input: u64, cost: &str, start_ms: i64) -> String {
        COST_STATE
            .replace(r#""inputTokens":10"#, &format!(r#""inputTokens":{input}"#))
            .replace(r#""costUSD":0.0123"#, &format!(r#""costUSD":{cost}"#))
            .replace("1790000000000", &start_ms.to_string())
    }

    fn stamped(kind: &str, at_ms: i64) -> String {
        let at = chrono::DateTime::from_timestamp_millis(at_ms)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        match kind {
            "user" => format!(
                r#"{{"type":"user","timestamp":"{at}","message":{{"role":"user","content":"hi"}}}}"#
            ),
            _ => format!(
                r#"{{"type":"assistant","timestamp":"{at}","message":{{"model":"claude-haiku-5-5","stop_reason":"end_turn","content":[]}}}}"#
            ),
        }
    }

    fn now_ms() -> i64 {
        i64::try_from(crate::telemetry::now_unix_nanos() / 1_000_000).unwrap()
    }

    const CODEX_TOTAL: &str = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1}}}}"#;

    /// A Claude Code run reads the transcript of the session its events
    /// name, even one written after the event that named it, and drains it
    /// at the run's end.
    #[test]
    fn a_claude_run_reads_the_transcript_its_events_name() {
        let config = tempfile::tempdir().unwrap();
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        usage.observe(&claude_event("s-1", "/work/x.y"));
        usage.poll();
        append(
            &config.path().join("projects/-work-x-y/s-1.jsonl"),
            &[
                r#"{"type":"user","message":{"role":"user","content":"hello"}}"#,
                r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","stop_reason":"end_turn","content":[]}}"#,
                COST_STATE,
            ],
        );
        let run = exported(&usage.finish("run1", EndReason::Exited, None));
        assert_eq!(run["gen_ai.usage.input_tokens"], int(350));
        assert_eq!(run["gen_ai.usage.output_tokens"], int(20));
        assert_eq!(run["deck.tokens.provenance"], text("provider_reported"));
        assert_eq!(run["deck.cost.microusd"], int(12300));
        assert_eq!(run["deck.run.termination"], text("completed"));
        assert_eq!(run["deck.quota.unavailable_reason"], text("no_channel"));
    }

    /// The earlier run's part of a resumed session's transcript.
    fn earlier_run(path: &Path, before: i64, total_start: i64) {
        append(
            path,
            &[
                &stamped("user", before),
                &stamped("assistant", before + 1),
                &cost_state(10, "0.0123", total_start),
            ],
        );
    }

    /// A resumed session's transcript credits the run only with what its
    /// total grew by since its last total before the run, however much the
    /// run had written by the time the deck first read it: here the new
    /// prompt, reply and total are all there before the first poll.
    #[test]
    fn a_resumed_transcript_counts_from_its_boundary_not_the_first_poll() {
        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("projects/-w/s-2.jsonl");
        let started = crate::telemetry::now_unix_nanos();
        let start_ms = now_ms();
        earlier_run(&path, start_ms - 60_000, start_ms - 120_000);
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), started);
        usage.observe(&claude_event("s-2", "/w"));
        append(
            &path,
            &[
                &stamped("user", start_ms + 1),
                &stamped("assistant", start_ms + 2),
                &cost_state(15, "0.0200", start_ms - 120_000),
            ],
        );
        usage.poll();
        let run = exported(&usage.finish("run2", EndReason::Exited, None));
        assert_eq!(run["gen_ai.usage.input_tokens"], int(5));
        assert_eq!(run["gen_ai.usage.output_tokens"], int(0));
        assert_eq!(run["deck.cost.microusd"], int(7700));
        assert_eq!(run["deck.run.termination"], text("completed"));
    }

    /// A resumed transcript first found by the search at the run's end — its
    /// session reported from a working directory other than its own — is
    /// counted from the same boundary.
    #[test]
    fn a_resumed_transcript_found_at_the_end_counts_from_its_boundary() {
        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("projects/-real-dir/s-3.jsonl");
        let started = crate::telemetry::now_unix_nanos();
        let start_ms = now_ms();
        earlier_run(&path, start_ms - 60_000, start_ms - 120_000);
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), started);
        usage.observe(&claude_event("s-3", "/reported/elsewhere"));
        usage.poll();
        append(
            &path,
            &[
                &stamped("user", start_ms + 1),
                &cost_state(14, "0.0200", start_ms - 120_000),
            ],
        );
        let run = exported(&usage.finish("run3", EndReason::Exited, None));
        assert_eq!(run["gen_ai.usage.input_tokens"], int(4));
        assert_eq!(run["deck.cost.microusd"], int(7700));
        assert_eq!(run["deck.run.last_turn"], text("mid_turn"));
    }

    /// In a resumed transcript, a total that started during the run is the
    /// run's alone, and one carried from before the run with no total before
    /// the boundary to count from is incomplete.
    #[test]
    fn a_resumed_transcripts_total_is_the_runs_only_by_its_start() {
        let config = tempfile::tempdir().unwrap();
        for (name, total_start, earlier_total, want) in [
            ("s-own", 1, true, Some(350)),
            ("s-carried", -120_000, false, None),
        ] {
            let path = config.path().join(format!("projects/-w/{name}.jsonl"));
            let started = crate::telemetry::now_unix_nanos();
            let start_ms = now_ms();
            if earlier_total {
                earlier_run(&path, start_ms - 60_000, start_ms - 120_000);
            } else {
                append(&path, &[&stamped("user", start_ms - 60_000)]);
            }
            let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), started);
            usage.observe(&claude_event(name, "/w"));
            append(
                &path,
                &[
                    &stamped("user", start_ms + 1),
                    &cost_state(10, "0.0123", start_ms + total_start),
                ],
            );
            let run = exported(&usage.finish(name, EndReason::Exited, None));
            match want {
                Some(input) => assert_eq!(run["gen_ai.usage.input_tokens"], int(input), "{name}"),
                None => {
                    assert_eq!(
                        run["deck.tokens.unavailable_reason"],
                        text("incomplete"),
                        "{name}"
                    );
                    assert!(!run.contains_key("gen_ai.usage.input_tokens"));
                }
            }
        }
    }

    /// A transcript that was there before the run began, holding a total but
    /// no stamped record to place the run's start by, is incomplete, not the
    /// earlier run's total.
    #[test]
    fn an_older_transcript_with_no_boundary_is_incomplete() {
        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("projects/-w/s-4.jsonl");
        append(&path, &[COST_STATE]);
        let probe = std::fs::metadata(&path).unwrap();
        if probe.created().is_err() {
            eprintln!("SKIP: this file system records no creation time");
            return;
        }
        let started = crate::telemetry::now_unix_nanos() + 1_000_000_000;
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), started);
        usage.observe(&claude_event("s-4", "/w"));
        append(&path, &[&cost_state(15, "0.0200", 1_790_000_000_000)]);
        let run = exported(&usage.finish("run4", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
    }

    /// Make `path` unreadable to this user; `false` (skip) when running as
    /// root, which reads it anyway.
    #[cfg(unix)]
    fn unreadable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        if super::super::effective_uid() == 0 {
            eprintln!("SKIP: root reads an unreadable file");
            return false;
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        true
    }

    /// A second Claude Code session whose transcript is missing, or there but
    /// unreadable, is an unknown part of the run: its total is incomplete and
    /// its last turn unknown, never the first session's figure and turn.
    #[test]
    fn a_claude_session_not_read_makes_the_run_incomplete() {
        for unreadable_second in [false, true] {
            let config = tempfile::tempdir().unwrap();
            let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
            usage.observe(&claude_event("s-a", "/w"));
            append(
                &config.path().join("projects/-w/s-a.jsonl"),
                &[
                    r#"{"type":"assistant","message":{"stop_reason":"end_turn"}}"#,
                    COST_STATE,
                ],
            );
            usage.poll();
            usage.observe(&claude_event("s-b", "/w"));
            if unreadable_second {
                let second = config.path().join("projects/-w/s-b.jsonl");
                append(&second, &[&cost_state(99, "1.0", 1)]);
                #[cfg(unix)]
                if !unreadable(&second) {
                    continue;
                }
                // Off Unix no mode makes a file unreadable to its owner, so
                // only the missing case runs there.
                #[cfg(not(unix))]
                continue;
            }
            let run = exported(&usage.finish("run5", EndReason::Exited, None));
            assert_eq!(
                run["deck.tokens.unavailable_reason"],
                text("incomplete"),
                "unreadable: {unreadable_second}"
            );
            assert!(!run.contains_key("gen_ai.usage.input_tokens"));
            assert_eq!(run["deck.run.last_turn"], text("unknown"));
            assert_eq!(run["deck.run.termination"], text("unknown"));
        }
    }

    /// A session whose transcript was not read is not covered by a later
    /// transcript only because that one's running total had started by the
    /// time the deck saw it: nothing ties the two totals together, so the
    /// run is incomplete rather than the later total.
    #[test]
    fn a_session_not_read_is_not_covered_by_an_earlier_starting_total() {
        let config = tempfile::tempdir().unwrap();
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        usage.observe(&claude_event("s-gone", "/w"));
        usage.observe(&claude_event("s-later", "/w"));
        append(
            &config.path().join("projects/-w/s-later.jsonl"),
            &[&cost_state(10, "0.0123", now_ms() - 60_000)],
        );
        let run = exported(&usage.finish("run6", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
        assert!(!run.contains_key("gen_ai.usage.input_tokens"));
    }

    /// A second Codex rollout that is missing, or unreadable, makes the
    /// run's tokens and allowance incomplete.
    #[test]
    fn a_codex_rollout_not_read_makes_the_run_incomplete() {
        for unreadable_second in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let day = home.path().join("sessions/2026/10/26");
            let first = day.join("rollout-a.jsonl");
            let second = day.join("rollout-b.jsonl");
            let sample = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1}},"rate_limits":{"plan_type":"pro","primary":{"used_percent":1.0,"window_minutes":300,"resets_at":1790500000}}}}"#;
            append(&first, &[sample, sample]);
            let usage = RunUsage::new(&AgentType::Codex, codex_dirs(home.path()), 0);
            usage.observe(&codex_event(&first));
            usage.observe(&codex_event(&second));
            if unreadable_second {
                append(&second, &[CODEX_TOTAL]);
                #[cfg(unix)]
                if !unreadable(&second) {
                    continue;
                }
                // Off Unix no mode makes a file unreadable to its owner, so
                // only the missing case runs there.
                #[cfg(not(unix))]
                continue;
            }
            let run = exported(&usage.finish("run7", EndReason::Exited, None));
            assert_eq!(
                run["deck.tokens.unavailable_reason"],
                text("incomplete"),
                "unreadable: {unreadable_second}"
            );
            assert_eq!(run["deck.quota.unavailable_reason"], text("incomplete"));
        }
    }

    /// A Codex rollout is read beneath its sessions directory: one whose
    /// ancestor is replaced by a symlink after it was found is not followed
    /// out of it, so the run is incomplete rather than reading the file the
    /// symlink leads to.
    #[test]
    fn a_codex_ancestor_swapped_after_admission_is_not_followed() {
        let home = tempfile::tempdir().unwrap();
        let day = home
            .path()
            .join("sessions")
            .join("2026")
            .join("10")
            .join("26");
        let rollout = day.join("rollout-swap.jsonl");
        append(&rollout, &[CODEX_TOTAL]);
        let usage = RunUsage::new(&AgentType::Codex, codex_dirs(home.path()), 0);
        usage.observe(&codex_event(&rollout));
        usage.poll();
        let outside = home.path().join("outside");
        append(
            &outside.join("rollout-swap.jsonl"),
            &[
                CODEX_TOTAL,
                &CODEX_TOTAL.replace(r#""input_tokens":1,"#, r#""input_tokens":777,"#),
            ],
        );
        std::fs::rename(&day, home.path().join("moved")).unwrap();
        super::super::link_dir(&outside, &day);
        let run = exported(&usage.finish("run8", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
        assert!(!run.contains_key("gen_ai.usage.input_tokens"));
    }

    /// A Claude Code project directory that is a symlink is not read through.
    #[test]
    fn a_symlinked_claude_project_directory_is_not_read() {
        let config = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        append(&outside.path().join("s-9.jsonl"), &[COST_STATE]);
        std::fs::create_dir_all(config.path().join("projects")).unwrap();
        super::super::link_dir(outside.path(), &config.path().join("projects").join("-w"));
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        usage.observe(&claude_event("s-9", "/w"));
        let run = exported(&usage.finish("run9", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("not_recorded"));
    }

    /// A Codex rollout outside Codex's own sessions directory is not read.
    #[test]
    fn a_rollout_outside_codex_home_is_not_read() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let rollout = elsewhere.path().join("rollout-x.jsonl");
        append(&rollout, &[CODEX_TOTAL]);
        std::fs::create_dir_all(home.path().join("sessions")).unwrap();
        let usage = RunUsage::new(&AgentType::Codex, codex_dirs(home.path()), 0);
        usage.observe(&codex_event(&rollout));
        let run = exported(&usage.finish("run10", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("not_recorded"));
        assert!(!run.contains_key("gen_ai.usage.input_tokens"));
    }

    const PI_REPLY: &str = r#"{"v":1,"type":"reply","agent":"pi","model":"gpt-5.4-mini","input":100,"output":20,"cache_read":50,"cache_write":0,"cost_usd":0.0042,"stop":"stop"}"#;

    /// A Pi run reads the deck's usage file for it, which is removed once
    /// read.
    #[test]
    fn the_usage_file_is_read_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run11.usage.jsonl");
        append(&file, &[]);
        let usage = RunUsage::new(
            &AgentType::Pi,
            usage_file_dirs(dir.path(), "run11.usage.jsonl"),
            0,
        );
        append(&file, &[PI_REPLY]);
        let run = exported(&usage.finish("run11", EndReason::Closed, None));
        assert_eq!(run["gen_ai.usage.input_tokens"], int(150));
        assert_eq!(run["deck.cost.provenance"], text("estimated"));
        assert_eq!(run["deck.run.termination"], text("completed"));
        assert!(!file.exists());
    }

    /// A Pi that completed one turn, started another and was closed before
    /// that turn's reply ended was interrupted mid-turn, not completed.
    #[test]
    fn a_pi_closed_in_a_later_turn_did_not_complete() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run12.usage.jsonl");
        append(
            &file,
            &[r#"{"v":1,"type":"turn_start","agent":"pi"}"#, PI_REPLY],
        );
        let usage = RunUsage::new(
            &AgentType::Pi,
            usage_file_dirs(dir.path(), "run12.usage.jsonl"),
            0,
        );
        usage.poll();
        append(&file, &[r#"{"v":1,"type":"turn_start","agent":"pi"}"#]);
        let run = exported(&usage.finish("run12", EndReason::Closed, None));
        assert_eq!(run["deck.run.last_turn"], text("mid_turn"));
        assert_eq!(run["deck.run.termination"], text("interrupted"));
        assert_eq!(run["gen_ai.usage.input_tokens"], int(150));
    }

    /// A record the agent did not finish writing when the run ended — a last
    /// line with no newline — leaves the run's figure incomplete and its last
    /// turn unknown, for a usage file, a Claude Code transcript and a Codex
    /// rollout alike.
    #[test]
    fn a_record_cut_off_at_the_end_makes_the_run_incomplete() {
        let cut = |line: &str| line[..line.len() / 2].to_string();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run13.usage.jsonl");
        append(&file, &[PI_REPLY]);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(cut(PI_REPLY).as_bytes())
            .unwrap();
        let usage = RunUsage::new(
            &AgentType::Pi,
            usage_file_dirs(dir.path(), "run13.usage.jsonl"),
            0,
        );
        let run = exported(&usage.finish("run13", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
        assert_eq!(run["deck.run.last_turn"], text("unknown"));

        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("projects/-w/s-cut.jsonl");
        append(&path, &[COST_STATE]);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(cut(COST_STATE).as_bytes())
            .unwrap();
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        usage.observe(&claude_event("s-cut", "/w"));
        let run = exported(&usage.finish("run14", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));

        let home = tempfile::tempdir().unwrap();
        let rollout = home.path().join("sessions/rollout-cut.jsonl");
        append(&rollout, &[CODEX_TOTAL]);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&rollout)
            .unwrap()
            .write_all(cut(CODEX_TOTAL).as_bytes())
            .unwrap();
        let usage = RunUsage::new(&AgentType::Codex, codex_dirs(home.path()), 0);
        usage.observe(&codex_event(&rollout));
        let run = exported(&usage.finish("run15", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
    }

    /// A tail cut off after only a few bytes — too short to hold a record's
    /// type — is still a record the agent did not finish: incomplete, last
    /// turn unknown, for a usage file and a Claude Code transcript alike.
    #[test]
    fn a_very_short_cut_off_tail_makes_the_run_incomplete() {
        let tail = |path: &Path, bytes: &str| {
            std::fs::OpenOptions::new()
                .append(true)
                .open(path)
                .unwrap()
                .write_all(bytes.as_bytes())
                .unwrap();
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run19.usage.jsonl");
        append(&file, &[PI_REPLY]);
        tail(&file, r#"{"v":1,"ty"#);
        let usage = RunUsage::new(
            &AgentType::Pi,
            usage_file_dirs(dir.path(), "run19.usage.jsonl"),
            0,
        );
        let run = exported(&usage.finish("run19", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
        assert_eq!(run["deck.run.last_turn"], text("unknown"));
        assert_eq!(run["deck.run.termination"], text("unknown"));

        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("projects/-w/s-short.jsonl");
        append(
            &path,
            &[
                r#"{"type":"assistant","message":{"stop_reason":"end_turn"}}"#,
                COST_STATE,
            ],
        );
        tail(&path, r#"{"type":"ass"#);
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        usage.observe(&claude_event("s-short", "/w"));
        let run = exported(&usage.finish("run20", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
        assert_eq!(run["deck.run.last_turn"], text("unknown"));
    }

    /// A Pi or OpenCode reply that completed, then a line the deck cannot
    /// read — another version — ends the run `unknown`, not `completed`: the
    /// lost line may have been a failure or a new turn. A later reply of the
    /// agent's says how it ended again.
    #[test]
    fn a_lost_line_after_a_completed_reply_leaves_the_ending_unknown() {
        let opencode_reply = r#"{"v":1,"type":"reply","agent":"opencode","id":"msg_1","model":"gpt-5.4-mini","input":100,"output":20,"cache_read":0,"cache_write":0,"cost_usd":0.1,"stop":"stop"}"#;
        for (agent, reply) in [
            (AgentType::Pi, PI_REPLY),
            (AgentType::OpenCode, opencode_reply),
        ] {
            for recovered in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let file = dir.path().join("run21.usage.jsonl");
                let lost = reply.replace(r#""v":1"#, r#""v":2"#);
                let again = reply.replace("msg_1", "msg_2");
                let mut lines = vec![reply, lost.as_str()];
                if recovered {
                    lines.push(&again);
                }
                append(&file, &lines);
                let usage =
                    RunUsage::new(&agent, usage_file_dirs(dir.path(), "run21.usage.jsonl"), 0);
                let run = exported(&usage.finish("run21", EndReason::Exited, None));
                let ending = if recovered { "completed" } else { "unknown" };
                assert_eq!(run["deck.run.last_turn"], text(ending), "{agent:?}");
                assert_eq!(run["deck.run.termination"], text(ending), "{agent:?}");
                assert_eq!(
                    run["deck.tokens.unavailable_reason"],
                    text("incomplete"),
                    "{agent:?}"
                );
            }
        }
    }

    /// A run the deck has no usage channel for is given, without reading,
    /// the record a drain of its readers gives: the same attributes, in the
    /// same order, however it ended.
    #[test]
    fn a_run_with_nothing_to_read_gets_what_a_drain_gives() {
        for agent in [AgentType::None, AgentType::Antigravity] {
            let usage = RunUsage::new(&agent, UsageDirs::default(), 0);
            assert!(!usage.reads(), "{agent:?}");
            for end in [
                EndReason::Exited,
                EndReason::Closed,
                EndReason::DaemonShutdown,
                EndReason::Unknown,
            ] {
                for code in [None, Some(0), Some(3)] {
                    assert_eq!(
                        usage.clone().finish("run9", end, code),
                        usage.clone().drain("run9", end, code),
                        "{agent:?} {end:?} {code:?}"
                    );
                }
            }
            // Its readers are never waited for.
            let held = usage.hold_readers();
            let finishing = usage.clone();
            std::thread::spawn(move || finishing.finish("run9", EndReason::Closed, None))
                .join()
                .unwrap();
            drop(held);
        }
        assert!(RunUsage::new(&AgentType::ClaudeCode, UsageDirs::default(), 0).reads());
    }

    /// An arbitrary command has no usage channel, and its exit status
    /// decides how it ended.
    #[test]
    fn a_command_ends_by_its_exit_status() {
        let ended = |code| {
            let usage = RunUsage::new(&AgentType::None, UsageDirs::default(), 0);
            exported(&usage.finish("run16", EndReason::Exited, code))
        };
        let failed = ended(Some(3));
        assert_eq!(failed["deck.run.termination"], text("failed"));
        assert_eq!(failed["deck.run.termination.provenance"], text("measured"));
        assert_eq!(failed["error.type"], text("nonzero_exit"));
        assert_eq!(failed["deck.tokens.unavailable_reason"], text("no_channel"));
        let completed = ended(Some(0));
        assert_eq!(completed["deck.run.termination"], text("completed"));
        assert!(!completed.contains_key("error.type"));
        assert_eq!(ended(None)["deck.run.termination"], text("unknown"));
    }

    /// Sessions past [`MAX_SESSIONS`] are not read, and the run's usage is
    /// incomplete rather than the part that was.
    #[test]
    fn too_many_sessions_make_the_usage_incomplete() {
        let config = tempfile::tempdir().unwrap();
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        for n in 0..=MAX_SESSIONS {
            usage.observe(&claude_event(&format!("s-{n}"), "/w"));
        }
        append(&config.path().join("projects/-w/s-0.jsonl"), &[COST_STATE]);
        let run = exported(&usage.finish("run17", EndReason::Exited, None));
        assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
    }

    /// A session past [`MAX_SESSIONS`] may hold the run's last turn: with
    /// every session the run did read ending completed, the run's ending is
    /// still unknown, not the last read session's.
    #[test]
    fn a_session_past_the_cap_leaves_the_ending_unknown() {
        for dropped in [false, true] {
            let config = tempfile::tempdir().unwrap();
            let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
            let sessions = if dropped {
                MAX_SESSIONS + 1
            } else {
                MAX_SESSIONS
            };
            for n in 0..sessions {
                let id = format!("s-{n}");
                usage.observe(&claude_event(&id, "/w"));
                if n < MAX_SESSIONS {
                    append(
                        &config.path().join(format!("projects/-w/{id}.jsonl")),
                        &[
                            r#"{"type":"assistant","message":{"model":"claude-haiku-5-5","stop_reason":"end_turn","content":[]}}"#,
                            COST_STATE,
                        ],
                    );
                }
            }
            let run = exported(&usage.finish("run22", EndReason::Exited, None));
            let ending = if dropped { "unknown" } else { "completed" };
            assert_eq!(
                run["deck.run.last_turn"],
                text(ending),
                "dropped: {dropped}"
            );
            assert_eq!(
                run["deck.run.termination"],
                text(ending),
                "dropped: {dropped}"
            );
        }
    }

    /// A Codex rollout with more left unread than the end-of-run drain
    /// reaches may hold later allowance samples and the run's last turn: its
    /// allowance is incomplete and its ending unknown, not what the read
    /// part said.
    #[test]
    fn a_backlog_left_after_the_drain_leaves_allowance_and_ending_unknown() {
        let sample = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1}},"rate_limits":{"plan_type":"pro","primary":{"used_percent":1.0,"window_minutes":300,"resets_at":1790500000}}}}"#;
        let done = r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#;
        let budget = 1024;
        for backlogged in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let rollout = home.path().join("sessions/2026/10/26/rollout-big.jsonl");
            append(&rollout, &[sample, done]);
            let usage = RunUsage::new(&AgentType::Codex, codex_dirs(home.path()), 0);
            usage.observe(&codex_event(&rollout));
            usage.poll();
            {
                let mut readers = lock(&usage.inner.readers);
                let session = &mut readers.codex[0];
                let reader = session.reader.take().expect("the rollout was found");
                session.reader = Some(reader.with_poll_budget(budget));
            }
            if backlogged {
                let filler = vec![CODEX_TOTAL; MAX_DRAIN_POLLS * budget as usize / 64];
                append(&rollout, &filler);
            }
            let run = exported(&usage.finish("run23", EndReason::Exited, None));
            if backlogged {
                assert_eq!(run["deck.quota.unavailable_reason"], text("incomplete"));
                assert!(!run.contains_key("deck.quota.used_from_bp"));
                assert_eq!(run["deck.run.last_turn"], text("unknown"));
                assert_eq!(run["deck.tokens.unavailable_reason"], text("incomplete"));
            } else {
                assert!(run.contains_key("deck.quota.used_from_bp"), "{run:?}");
                assert_eq!(run["deck.run.last_turn"], text("completed"));
            }
        }
    }

    /// The card-surface events the deck makes for a pane, filed under its
    /// placeholder key, name no session of the agent's: they add no session
    /// a run would otherwise count as not read.
    #[test]
    fn the_decks_own_card_events_name_no_session() {
        let config = tempfile::tempdir().unwrap();
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        let mut card = claude_event(&crate::state::placeholder_session_id("p"), "/w");
        card.pane_id = Some("p".to_string());
        usage.observe(&card);
        usage.observe(&claude_event("s-1", "/w"));
        append(&config.path().join("projects/-w/s-1.jsonl"), &[COST_STATE]);
        let run = exported(&usage.finish("run18", EndReason::Exited, None));
        assert_eq!(run["gen_ai.usage.input_tokens"], int(350));
    }

    /// Noting a session reads nothing and does not wait for a poll that is
    /// reading: the readers and the observed sessions are behind separate
    /// locks.
    #[test]
    fn observing_does_not_wait_for_a_poll() {
        let config = tempfile::tempdir().unwrap();
        let usage = RunUsage::new(&AgentType::ClaudeCode, claude_dirs(config.path()), 0);
        let held = lock(&usage.inner.readers);
        usage.observe(&claude_event("s-1", "/w"));
        drop(held);
        assert_eq!(lock(&usage.inner.inbox).claude.len(), 1);
    }

    // --- the busy-deck benchmark (synthetic records, no agent's content) ---

    mod busy_deck {
        use super::*;
        use std::io::BufWriter;
        use std::time::{Duration, Instant};

        /// A deterministic generator, so every run of the benchmark writes
        /// the same bytes.
        struct Rng(u64);

        impl Rng {
            fn next(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                self.0 >> 33
            }

            /// A line length around `mean`: 0.2× to 1.8×, and one line in
            /// 50 twelve times as long, as a large tool output is.
            fn len(&mut self, mean: usize) -> usize {
                if self.next().is_multiple_of(50) {
                    mean * 12
                } else {
                    mean * (20 + (self.next() % 161) as usize) / 100
                }
            }
        }

        /// JSON string content: words with an escaped newline or quote now
        /// and then, as tool output has. A backslash only ever opens a
        /// two-byte escape, so [`Filler::text`] can cut it anywhere else.
        struct Filler(String);

        impl Filler {
            fn new(rng: &mut Rng) -> Self {
                let mut pool = String::with_capacity(1 << 20);
                while pool.len() < 1 << 20 {
                    match rng.next() % 12 {
                        0 => pool.push_str("\\n"),
                        1 => pool.push_str("\\\""),
                        _ => {
                            for _ in 0..(2 + rng.next() % 9) {
                                pool.push((b'a' + (rng.next() % 26) as u8) as char);
                            }
                            pool.push(' ');
                        }
                    }
                }
                Filler(pool)
            }

            /// A run of the pool about `mean` bytes long ([`Rng::len`]).
            fn text(&self, rng: &mut Rng, mean: usize) -> &str {
                let pool = self.0.as_bytes();
                let len = rng.len(mean).min(pool.len() / 2);
                let mut start = (rng.next() as usize) % (pool.len() - len);
                if start > 0 && pool[start - 1] == b'\\' {
                    start += 1;
                }
                let mut end = start + len;
                if pool[end - 1] == b'\\' {
                    end -= 1;
                }
                &self.0[start..end]
            }
        }

        #[derive(Clone, Copy, PartialEq)]
        enum Kind {
            Claude,
            Codex,
            Pi,
            OpenCode,
        }

        /// One open run of the deck: its record and the stream of lines its
        /// agent appends to it, shaped (kinds of line, share of lines the
        /// reader deserialises, mean length of each) like the transcripts and
        /// rollouts measured on the development machine.
        struct Run {
            kind: Kind,
            path: PathBuf,
            usage: RunUsage,
            n: u64,
            start_ms: i64,
        }

        impl Run {
            fn next_line(&mut self, f: &Filler, rng: &mut Rng) -> String {
                let n = self.n;
                self.n += 1;
                let at = chrono::DateTime::from_timestamp_millis(self.start_ms + n as i64)
                    .unwrap()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                match self.kind {
                    // Two of every five lines a turn's record (4.9 KB on
                    // average), the rest other records (1.75 KB).
                    Kind::Claude => match n % 5 {
                        0 => format!(
                            r#"{{"type":"user","timestamp":"{at}","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_1","content":"{}"}}]}}}}"#,
                            f.text(rng, 4900)
                        ),
                        1 => format!(
                            r#"{{"type":"assistant","timestamp":"{at}","message":{{"model":"claude-haiku-5-5","stop_reason":"tool_use","usage":{{"input_tokens":3,"output_tokens":120,"cache_read_input_tokens":40000,"cache_creation_input_tokens":500}},"content":[{{"type":"text","text":"{}"}}]}}}}"#,
                            f.text(rng, 4900)
                        ),
                        _ if n % 50 == 49 => cost_state(n, "0.5", self.start_ms),
                        _ => format!(
                            r#"{{"type":"progress","timestamp":"{at}","data":"{}"}}"#,
                            f.text(rng, 1750)
                        ),
                    },
                    // A turn of 48 lines: its start and context, five rounds
                    // of eight items (6.5 KB on average) and a running total,
                    // and its end.
                    Kind::Codex => match n % 48 {
                        0 => r#"{"timestamp":"t","type":"event_msg","payload":{"type":"task_started","turn_id":"u1"}}"#.to_string(),
                        1 => r#"{"timestamp":"t","type":"turn_context","payload":{"turn_id":"u1","cwd":"/w","model":"gpt-5.4"}}"#.to_string(),
                        47 => r#"{"timestamp":"t","type":"event_msg","payload":{"type":"task_complete","turn_id":"u1","last_agent_message":"done"}}"#.to_string(),
                        i if (i - 2) % 9 == 8 => format!(
                            r#"{{"timestamp":"t","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{n}00,"cached_input_tokens":{n}0,"cache_write_input_tokens":0,"output_tokens":{n},"reasoning_output_tokens":0,"total_tokens":{n}01}},"last_token_usage":{{"input_tokens":1,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":0,"total_tokens":2}},"model_context_window":272000}},"rate_limits":{{"limit_id":"codex","primary":{{"used_percent":12.0,"window_minutes":10080,"resets_at":1790000000}},"secondary":null,"plan_type":"prolite"}}}}}}"#
                        ),
                        _ => format!(
                            r#"{{"timestamp":"t","type":"response_item","payload":{{"type":"function_call_output","call_id":"c1","output":"{}"}}}}"#,
                            f.text(rng, 6500)
                        ),
                    },
                    Kind::Pi if n.is_multiple_of(2) => {
                        r#"{"v":1,"type":"turn_start","agent":"pi"}"#.to_string()
                    }
                    Kind::Pi => PI_REPLY.to_string(),
                    Kind::OpenCode => format!(
                        r#"{{"v":1,"type":"reply","agent":"opencode","id":"msg_{n}","model":"gpt-5.4-mini","input":100,"output":20,"cache_read":0,"cache_write":0,"cost_usd":0.001,"stop":"stop"}}"#
                    ),
                }
            }

            /// Append lines until the record has grown by `bytes`, or by
            /// `lines` lines when `bytes` is 0; returns the bytes appended.
            fn append(&mut self, f: &Filler, rng: &mut Rng, bytes: u64, lines: usize) -> u64 {
                let file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                    .unwrap();
                let mut out = BufWriter::new(file);
                let (mut written, mut count) = (0u64, 0usize);
                while (bytes > 0 && written < bytes) || (bytes == 0 && count < lines) {
                    let line = self.next_line(f, rng);
                    writeln!(out, "{line}").unwrap();
                    written += line.len() as u64 + 1;
                    count += 1;
                }
                out.flush().unwrap();
                written
            }
        }

        /// The deck: what each run's record holds before the first poll.
        /// Two long Claude Code transcripts (16 MiB, about the longest of
        /// the 692 on the development machine) and six of its median size,
        /// two long Codex rollouts (9 MiB, about its longest of 230) and six
        /// of its median size, four Pi and four OpenCode usage files.
        const DECK: &[(Kind, u64)] = &[
            (Kind::Claude, 16 << 20),
            (Kind::Claude, 16 << 20),
            (Kind::Claude, 1_650_000),
            (Kind::Claude, 1_650_000),
            (Kind::Claude, 1_650_000),
            (Kind::Claude, 1_650_000),
            (Kind::Claude, 1_650_000),
            (Kind::Claude, 1_650_000),
            (Kind::Codex, 9 << 20),
            (Kind::Codex, 9 << 20),
            (Kind::Codex, 1_530_000),
            (Kind::Codex, 1_530_000),
            (Kind::Codex, 1_530_000),
            (Kind::Codex, 1_530_000),
            (Kind::Codex, 1_530_000),
            (Kind::Codex, 1_530_000),
            (Kind::Pi, 0),
            (Kind::Pi, 0),
            (Kind::Pi, 0),
            (Kind::Pi, 0),
            (Kind::OpenCode, 0),
            (Kind::OpenCode, 0),
            (Kind::OpenCode, 0),
            (Kind::OpenCode, 0),
        ];

        /// Lines one run appends between two polls in the steady state.
        fn lines_per_tick(kind: Kind) -> usize {
            match kind {
                Kind::Claude => 3,
                Kind::Codex => 5,
                Kind::Pi => 2,
                Kind::OpenCode => 1,
            }
        }

        struct Dirs {
            claude: PathBuf,
            codex: PathBuf,
            usage: PathBuf,
        }

        /// A fresh [`RunUsage`] for the `i`th run's record, which must be
        /// there already.
        fn open(dirs: &Dirs, i: usize, kind: Kind, path: &Path) -> RunUsage {
            let started = crate::telemetry::now_unix_nanos();
            match kind {
                Kind::Claude => {
                    let usage =
                        RunUsage::new(&AgentType::ClaudeCode, claude_dirs(&dirs.claude), started);
                    usage.observe(&claude_event(&format!("s-{i}"), &format!("/work/run-{i}")));
                    usage
                }
                Kind::Codex => {
                    let usage = RunUsage::new(&AgentType::Codex, codex_dirs(&dirs.codex), started);
                    usage.observe(&codex_event(path));
                    usage
                }
                Kind::Pi | Kind::OpenCode => {
                    let agent = if kind == Kind::Pi {
                        AgentType::Pi
                    } else {
                        AgentType::OpenCode
                    };
                    let name = path.file_name().unwrap().to_str().unwrap();
                    RunUsage::new(&agent, usage_file_dirs(&dirs.usage, name), started)
                }
            }
        }

        fn record_path(dirs: &Dirs, i: usize, kind: Kind) -> PathBuf {
            match kind {
                Kind::Claude => dirs
                    .claude
                    .join(format!("projects/-work-run-{i}/s-{i}.jsonl")),
                Kind::Codex => dirs
                    .codex
                    .join(format!("sessions/2026/10/26/rollout-{i}.jsonl")),
                Kind::Pi | Kind::OpenCode => dirs.usage.join(format!("run{i}.usage.jsonl")),
            }
        }

        fn backlogged(usage: &RunUsage) -> bool {
            lock(&usage.inner.readers).backlogged()
        }

        fn us(d: Duration) -> f64 {
            d.as_secs_f64() * 1e6
        }

        /// `name`: how many, median, 95th percentile, maximum and mean.
        fn report(name: &str, durations: &mut [Duration]) {
            durations.sort_unstable();
            let q = |p: f64| us(durations[((durations.len() - 1) as f64 * p).round() as usize]);
            let mean = durations.iter().map(|d| us(*d)).sum::<f64>() / durations.len() as f64;
            println!(
                "{name}: n {}, median {:.1} µs, p95 {:.1} µs, max {:.1} µs, mean {:.1} µs",
                durations.len(),
                q(0.5),
                q(0.95),
                q(1.0),
                mean
            );
        }

        fn load_average() -> String {
            std::fs::read_to_string("/proc/loadavg")
                .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" / "))
                .unwrap_or_else(|_| "unavailable".into())
        }

        /// The busy-deck half of the per-poll cost measurement (PRD #1858).
        /// Not a `#[spec]` test, and a no-op unless
        /// `DAD_ACCOUNTING_BENCH_BUSY_DECK` is set: then it writes the
        /// [`DECK`] of synthetic records — nobody's content — into a scratch
        /// directory and times, as the exporter's poll does it (every open
        /// run's [`RunUsage::poll`] in turn on one thread): the first whole
        /// poll of a deck whose records are all already there, and the polls
        /// after it until no reader has a backlog; [`RunUsage::finish`] of
        /// one long run of each kind, never polled and polled up to date;
        /// whole polls with a few lines appended to every run before each;
        /// and idle whole polls. Prints aggregates only. Run it in an
        /// optimised build;
        /// `docs/develop/telemetry.md` has the command.
        #[test]
        fn overhead_of_polling_a_busy_deck() {
            if std::env::var_os("DAD_ACCOUNTING_BENCH_BUSY_DECK").is_none() {
                return;
            }
            let scratch = crate::test_temp::tempdir().unwrap();
            let dirs = Dirs {
                claude: scratch.path().join("claude"),
                codex: scratch.path().join("codex"),
                usage: scratch.path().join("usage"),
            };
            std::fs::create_dir_all(&dirs.usage).unwrap();
            let mut rng = Rng(1858);
            let filler = Filler::new(&mut rng);
            let start_ms = now_ms();
            let mut runs: Vec<Run> = Vec::new();
            let mut deck_bytes = 0;
            for (i, &(kind, bytes)) in DECK.iter().enumerate() {
                let path = record_path(&dirs, i, kind);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let mut run = Run {
                    kind,
                    usage: RunUsage::new(&AgentType::None, UsageDirs::default(), 0),
                    path,
                    n: 0,
                    start_ms,
                };
                deck_bytes += run.append(&filler, &mut rng, bytes, 400);
                runs.push(run);
            }
            println!("load average at start: {}", load_average());
            println!(
                "deck: {} open runs, {deck_bytes} bytes of records",
                runs.len()
            );

            // The first poll of a deck whose records are already there, then
            // the polls until every reader has caught up.
            let (mut first, mut first_run, mut catch_up) = (Vec::new(), Vec::new(), Vec::new());
            let mut catch_up_polls = 0;
            for _ in 0..5 {
                for (i, run) in runs.iter_mut().enumerate() {
                    run.usage = open(&dirs, i, run.kind, &run.path);
                }
                let mut whole = Duration::ZERO;
                for run in &runs {
                    let started = Instant::now();
                    run.usage.poll();
                    let took = started.elapsed();
                    first_run.push(took);
                    whole += took;
                }
                first.push(whole);
                let mut polls = 0;
                while runs.iter().any(|r| backlogged(&r.usage)) {
                    let started = Instant::now();
                    for run in &runs {
                        run.usage.poll();
                    }
                    catch_up.push(started.elapsed());
                    polls += 1;
                }
                catch_up_polls = polls;
            }
            report("cold, first whole poll of the deck", &mut first);
            report("cold, one run's first poll", &mut first_run);
            report(
                &format!(
                    "cold, each whole poll after the first until caught up ({catch_up_polls} a time)"
                ),
                &mut catch_up,
            );

            // A final drain of one long run of each kind: never polled (its
            // whole record a backlog), and polled up to date before a few
            // more lines.
            for i in [0, 8] {
                let (mut cold, mut warm) = (Vec::new(), Vec::new());
                for _ in 0..5 {
                    let run = &mut runs[i];
                    let usage = open(&dirs, i, run.kind, &run.path);
                    let started = Instant::now();
                    let export = usage.finish("bench", EndReason::Exited, None);
                    cold.push(started.elapsed());
                    assert!(!export.run.is_empty());
                    let usage = open(&dirs, i, run.kind, &run.path);
                    loop {
                        usage.poll();
                        if !backlogged(&usage) {
                            break;
                        }
                    }
                    let lines = lines_per_tick(run.kind);
                    run.append(&filler, &mut rng, 0, lines);
                    let started = Instant::now();
                    usage.finish("bench", EndReason::Exited, None);
                    warm.push(started.elapsed());
                }
                let size = std::fs::metadata(&runs[i].path).unwrap().len();
                let name = if runs[i].kind == Kind::Claude {
                    "Claude Code transcript"
                } else {
                    "Codex rollout"
                };
                report(
                    &format!("final drain, {size}-byte {name} never polled"),
                    &mut cold,
                );
                report(
                    &format!("final drain, {size}-byte {name} polled up to date"),
                    &mut warm,
                );
            }

            // The steady state: a few lines appended to every run before each
            // whole poll, then idle whole polls.
            let (mut whole, mut per_run, mut idle) = (Vec::new(), Vec::new(), Vec::new());
            let mut per_kind: Vec<(Kind, Vec<Duration>)> =
                [Kind::Claude, Kind::Codex, Kind::Pi, Kind::OpenCode]
                    .into_iter()
                    .map(|k| (k, Vec::new()))
                    .collect();
            let mut appended = 0u64;
            const TICKS: usize = 500;
            for _ in 0..TICKS {
                for run in &mut runs {
                    let lines = lines_per_tick(run.kind);
                    appended += run.append(&filler, &mut rng, 0, lines);
                }
                let mut tick = Duration::ZERO;
                for run in &runs {
                    let started = Instant::now();
                    run.usage.poll();
                    let took = started.elapsed();
                    per_run.push(took);
                    per_kind
                        .iter_mut()
                        .find(|(k, _)| *k == run.kind)
                        .unwrap()
                        .1
                        .push(took);
                    tick += took;
                }
                whole.push(tick);
            }
            for _ in 0..TICKS {
                let started = Instant::now();
                for run in &runs {
                    run.usage.poll();
                }
                idle.push(started.elapsed());
            }
            println!(
                "steady state: {} bytes appended per whole poll on average",
                appended / TICKS as u64
            );
            report("steady state, whole poll of the deck", &mut whole);
            report("steady state, one run's poll", &mut per_run);
            for (kind, durations) in &mut per_kind {
                let name = match kind {
                    Kind::Claude => "Claude Code",
                    Kind::Codex => "Codex",
                    Kind::Pi => "Pi",
                    Kind::OpenCode => "OpenCode",
                };
                report(&format!("steady state, one {name} run's poll"), durations);
            }
            report("idle, whole poll of the deck", &mut idle);
            println!("load average at end: {}", load_average());
        }
    }
}

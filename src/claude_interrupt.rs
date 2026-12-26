//! Read a Claude Code session log for the person interrupting a running turn
//! (issue #2944).
//!
//! Claude Code runs no hook when the person presses Esc or Ctrl+C: its `Stop`
//! hook is for a turn that ended by itself. What it does do is append a
//! record of the interrupt to the session's transcript, so the daemon reads
//! the end of that file, and only while it has a reason to.
//!
//! * **Which file.** Claude Code's hooks carry the transcript's
//!   `transcript_path`. The hook CLI forwards it as
//!   [`CLAUDE_TRANSCRIPT_PATH_METADATA_KEY`], and the daemon keeps it with the
//!   turn it is part of ([`ClaudeTurns::note`]), for an event whose pane and
//!   agent name the pane's live owner.
//! * **When.** [`InterruptWatcher::due`] names the agents to look at: those
//!   with a turn under way whose pane took input from a person, or whose turn
//!   started, within [`WATCH_AFTER_INPUT`]. The keys themselves are not
//!   interpreted: a terminal can encode Esc and Ctrl+C in several ways, and
//!   answering No at a permission prompt interrupts the turn too. The log
//!   decides, not the key.
//! * **What counts.** [`interrupted_since`]: the transcript's last
//!   conversation record is Claude Code's own interrupt record, written since
//!   the turn started. `interruptedMessageId` is not required: some interrupt
//!   records lack it.
//! * **An Esc before any output** (issue #2985) is the one Claude Code does
//!   not record: it puts the prompt back in its input box and leaves the log
//!   as a turn still waiting for its first output has it. So such a turn also
//!   ends when the person has pressed a key since it started, the log's last
//!   conversation record is still its prompt, and the screen shows no running
//!   turn and that same prompt in the input box ([`holds_prompt`]), with the
//!   rows above the box unchanged for [`STILL_FOR`]. The
//!   running-turn line going away is not enough: Claude Code 2.1.358 stops
//!   drawing `esc to interrupt` as soon as the person types ahead, and draws
//!   no spinner while it writes its reply (measured 2026-12-25). Nor is the
//!   prompt in the box: the person can type it again meanwhile, and the log
//!   has no answer until the reply's first block is complete.

use std::collections::HashMap;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Component, Path};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use crate::doorbell_screen::StoppedBox;
use crate::event::{AgentEvent, AgentType, EventType};

/// `AgentEvent.metadata` key on a Claude Code event carrying the hook
/// payload's `transcript_path`.
pub const CLAUDE_TRANSCRIPT_PATH_METADATA_KEY: &str = "claude_transcript_path";

/// The longest path [`CLAUDE_TRANSCRIPT_PATH_METADATA_KEY`] may carry.
pub const MAX_PATH_BYTES: usize = 4096;

/// How often the daemon looks at the turns it is watching.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// How long after a person's last input to a pane its transcript is read.
pub const WATCH_AFTER_INPUT: Duration = Duration::from_secs(15);

/// How long the rows above the input box must stand unchanged before a prompt
/// back in the box counts as a stopped turn. While Claude Code 2.1.358 wrote a
/// reply with the same prompt typed in the box, they stood for at most 0.46 s
/// (two runs of Sonnet 5.6 and one of Opus 5.6, sampled at 50 ms on
/// 2026-12-25); after an Esc they did not change.
pub const STILL_FOR: Duration = Duration::from_millis(1500);

/// The most read from the end of a transcript in one look.
pub const TAIL_BYTES: u64 = 256 * 1024;

/// The texts of Claude Code's interrupt record, the second written when a
/// tool was running or being asked about.
const INTERRUPT_TEXTS: [&str; 2] = [
    "[Request interrupted by user]",
    "[Request interrupted by user for tool use]",
];

/// Whether `path` may be carried as [`CLAUDE_TRANSCRIPT_PATH_METADATA_KEY`].
/// Checked by the hook CLI and again by the daemon.
pub fn admissible_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= MAX_PATH_BYTES
}

/// One agent's Claude Code session, as its hooks last described it.
#[derive(Debug, Clone)]
struct Session {
    pane_id: String,
    session_id: String,
    path: Option<String>,
    /// When the turn under way started, by the hook's clock; `None` between
    /// turns.
    started_at: Option<DateTime<Utc>>,
    /// Which turn of the agent's it is.
    turn: u64,
    /// The pane's count of the person's inputs when that turn started.
    input_seq: u64,
}

/// A Claude Code turn under way whose transcript is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningTurn {
    pub pane_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub path: String,
    pub started_at: DateTime<Utc>,
    pub turn: u64,
    pub input_seq: u64,
}

/// The Claude Code turns the hook loop has seen, by agent. Shared by the hook
/// loop, which notes each event before applying it, and the monitor.
#[derive(Debug, Default)]
pub struct ClaudeTurns {
    sessions: Mutex<HashMap<String, Session>>,
}

impl ClaudeTurns {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Session>> {
        self.sessions.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Note a hook event of the pane's live owner. A prompt starts a turn; so
    /// does other work reported with none under way (Claude Code starts a turn
    /// for a background task without a prompt). The end of a compaction, a
    /// `Thinking` with no prompt, is part of the turn it happened in.
    /// `input_seq` is the pane's count of the person's inputs so far.
    pub fn note(&self, event: &AgentEvent, input_seq: u64) {
        if event.agent_type != AgentType::ClaudeCode
            || event.is_daemon_synthetic()
            || event.is_wrapper_output_classified()
            || event.is_from_subagent()
        {
            return;
        }
        let (Some(pane_id), Some(agent_id)) = (&event.pane_id, &event.agent_id) else {
            return;
        };
        let mut sessions = self.lock();
        let session = sessions.entry(agent_id.clone()).or_insert_with(|| Session {
            pane_id: pane_id.clone(),
            session_id: event.session_id.clone(),
            path: None,
            started_at: None,
            turn: 0,
            input_seq,
        });
        session.pane_id.clone_from(pane_id);
        if session.session_id != event.session_id {
            session.session_id.clone_from(&event.session_id);
            session.path = None;
            session.started_at = None;
        }
        if let Some(path) = event.metadata.get(CLAUDE_TRANSCRIPT_PATH_METADATA_KEY) {
            session.path = Some(path.clone());
        }
        let starts = match event.event_type {
            EventType::Thinking if event.user_prompt.is_some() => true,
            EventType::Thinking
            | EventType::ToolStart
            | EventType::Compacting
            | EventType::PermissionRequest => session.started_at.is_none(),
            EventType::Idle
            | EventType::Error
            | EventType::QuotaBlocked
            | EventType::SessionStart
            | EventType::SessionEnd => {
                session.started_at = None;
                false
            }
            _ => false,
        };
        if starts {
            session.started_at = Some(event.timestamp);
            session.turn += 1;
            session.input_seq = input_seq;
        }
    }

    /// Every turn under way whose transcript is known, dropping the agents
    /// `live` no longer names as their pane's owner.
    pub fn running(&self, live: impl Fn(&str, &str) -> bool) -> Vec<RunningTurn> {
        // `live` asks the registry, so it is not called under this lock.
        let known: Vec<(String, Session)> = self
            .lock()
            .iter()
            .map(|(agent, session)| (agent.clone(), session.clone()))
            .collect();
        let mut running = Vec::new();
        for (agent_id, session) in known {
            if !live(&session.pane_id, &agent_id) {
                self.lock().remove(&agent_id);
                continue;
            }
            if let (Some(path), Some(started_at)) = (session.path, session.started_at) {
                running.push(RunningTurn {
                    pane_id: session.pane_id,
                    agent_id,
                    session_id: session.session_id,
                    path,
                    started_at,
                    turn: session.turn,
                    input_seq: session.input_seq,
                });
            }
        }
        running
    }

    /// Whether `turn` is still the agent's turn under way. The hook loop notes
    /// an event before it applies it, so under the state lock a `true` means
    /// the card shows nothing newer than that turn.
    pub fn still_running(&self, turn: &RunningTurn) -> bool {
        self.lock().get(&turn.agent_id).is_some_and(|session| {
            session.turn == turn.turn
                && session.session_id == turn.session_id
                && session.started_at.is_some()
        })
    }

    /// `turn` was reported interrupted: it is no longer under way.
    pub fn ended(&self, turn: &RunningTurn) {
        if let Some(session) = self.lock().get_mut(&turn.agent_id)
            && session.turn == turn.turn
        {
            session.started_at = None;
        }
    }
}

/// What the monitor remembers of one agent between looks.
#[derive(Debug)]
struct Watch {
    input_seq: u64,
    turn: u64,
    until: Instant,
    /// The transcript's length at the last look, which need not be repeated
    /// while it stands.
    read_len: Option<u64>,
    /// The prompt that look found still unanswered ([`unanswered_prompt`]).
    unanswered: Option<String>,
    /// The rows above the box while it has held that prompt with no turn
    /// running, and since when they have stood.
    still: Option<(Vec<String>, Instant)>,
}

/// Which running turns to look at, and what their transcripts say.
#[derive(Debug, Default)]
pub struct InterruptWatcher {
    watches: HashMap<String, Watch>,
}

impl InterruptWatcher {
    /// The turns of `running` whose transcript is worth reading at `now`:
    /// `input_seq` answers a pane's count of a person's inputs.
    pub fn due(
        &mut self,
        running: Vec<RunningTurn>,
        now: Instant,
        input_seq: impl Fn(&str) -> u64,
    ) -> Vec<RunningTurn> {
        self.watches
            .retain(|agent, _| running.iter().any(|turn| turn.agent_id == *agent));
        running
            .into_iter()
            .filter(|turn| {
                let seq = input_seq(&turn.pane_id);
                let watch = self
                    .watches
                    .entry(turn.agent_id.clone())
                    .or_insert_with(|| Watch {
                        input_seq: seq,
                        turn: turn.turn,
                        until: now + WATCH_AFTER_INPUT,
                        read_len: None,
                        unanswered: None,
                        still: None,
                    });
                if watch.input_seq != seq || watch.turn != turn.turn {
                    if watch.turn != turn.turn {
                        watch.read_len = None;
                        watch.unanswered = None;
                        watch.still = None;
                    }
                    watch.input_seq = seq;
                    watch.turn = turn.turn;
                    watch.until = now + WATCH_AFTER_INPUT;
                }
                now < watch.until
            })
            .collect()
    }

    /// The turns of `due` the person interrupted: those their transcripts
    /// record as interrupted, and those stopped before any output, where
    /// `stopped_box` answers what the turn's input box holds while the screen
    /// shows no turn running, which has to stand for [`STILL_FOR`]. File IO.
    pub fn read(
        &mut self,
        due: Vec<RunningTurn>,
        now: Instant,
        stopped_box: impl Fn(&RunningTurn) -> Option<StoppedBox>,
    ) -> Vec<RunningTurn> {
        due.into_iter()
            .filter(|turn| {
                let Some((mut file, len)) = open_transcript(&turn.path) else {
                    return false;
                };
                let Some(watch) = self.watches.get_mut(&turn.agent_id) else {
                    return false;
                };
                if watch.read_len != Some(len) {
                    watch.read_len = Some(len);
                    let last = read_tail(&mut file, len).and_then(|tail| last_record(&tail));
                    if last
                        .as_ref()
                        .is_some_and(|record| interrupt_since(record, turn.started_at))
                    {
                        watch.unanswered = None;
                        return true;
                    }
                    watch.unanswered = last.as_ref().and_then(unanswered_prompt);
                }
                let shown = (watch.input_seq != turn.input_seq)
                    .then_some(watch.unanswered.as_deref())
                    .flatten()
                    .and_then(|prompt| {
                        stopped_box(turn).filter(|shown| holds_prompt(&shown.text, prompt))
                    });
                let Some(shown) = shown else {
                    watch.still = None;
                    return false;
                };
                match &watch.still {
                    Some((above, since)) if *above == shown.above => {
                        now.duration_since(*since) >= STILL_FOR
                    }
                    _ => {
                        watch.still = Some((shown.above, now));
                        false
                    }
                }
            })
            .collect()
    }
}

/// Open the transcript at `path` read-only, with its length. Refused unless
/// the path is absolute, has no `..` and ends in `.jsonl`, and the opened file
/// is a regular one of this user's, not reached through a final symlink (Unix:
/// and opened without waiting on a FIFO; Windows: one the system or the
/// administrators own passes too, as an elevated Claude Code leaves it).
fn open_transcript(path: &str) -> Option<(std::fs::File, u64)> {
    let path = Path::new(path);
    if !path.is_absolute()
        || path.components().any(|c| c == Component::ParentDir)
        || path.extension().and_then(|e| e.to_str()) != Some("jsonl")
    {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    // Opens a link itself, which is then no regular file.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        // SAFETY: `geteuid` takes no arguments and cannot fail.
        if meta.uid() != unsafe { libc::geteuid() } {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle as _;
        crate::platform::fsperm::verify_owner_is_user_or_administrators(file.as_raw_handle())
            .ok()?;
    }
    Some((file, meta.len()))
}

/// The last [`TAIL_BYTES`] of `file` up to `len`. A first line the window cut
/// in half stays in; it does not parse and is skipped.
fn read_tail(file: &mut std::fs::File, len: u64) -> Option<Vec<u8>> {
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.take(len - start).read_to_end(&mut tail).ok()?;
    Some(tail)
}

/// The last conversation record of the transcript ending in `tail`.
/// Bookkeeping records, a subagent's (`isSidechain`) and injected ones
/// (`isMeta`) are passed over.
fn last_record(tail: &[u8]) -> Option<serde_json::Value> {
    tail.rsplit(|&b| b == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .find(|record| {
            let flag = |key: &str| record.get(key).and_then(|v| v.as_bool()) == Some(true);
            matches!(
                record.get("type").and_then(|t| t.as_str()),
                Some("user" | "assistant")
            ) && !flag("isSidechain")
                && !flag("isMeta")
        })
}

/// Whether the last conversation record of the transcript ending in `tail` is
/// the person's interrupt, written at or after `started_at`.
///
/// Anything Claude Code recorded in the conversation after an interrupt, such
/// as the person's next prompt, means the session has moved on. A resumed or
/// forked session copies older records with their own times, so an interrupt
/// from before the turn does not count.
pub fn interrupted_since(tail: &[u8], started_at: DateTime<Utc>) -> bool {
    last_record(tail).is_some_and(|record| interrupt_since(&record, started_at))
}

fn interrupt_since(record: &serde_json::Value, started_at: DateTime<Utc>) -> bool {
    is_interrupt(record)
        && record
            .get("timestamp")
            .and_then(|t| t.as_str())
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .is_some_and(|at| at >= started_at)
}

/// The prompt `record`, a transcript's last conversation record, carries:
/// one Claude Code has recorded no answer to yet. `None` for any other
/// record, a tool's result included.
fn unanswered_prompt(record: &serde_json::Value) -> Option<String> {
    if record.get("type").and_then(|t| t.as_str()) != Some("user") || is_interrupt(record) {
        return None;
    }
    let content = record.pointer("/message/content")?;
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    let mut prompt = String::new();
    for block in content.as_array()? {
        match block.get("type").and_then(|t| t.as_str()) {
            Some("text") => prompt.push_str(block.get("text")?.as_str()?),
            Some("image") => {}
            _ => return None,
        }
    }
    Some(prompt)
}

/// Whether `shown`, the text in Claude Code's input box, is `prompt` as the
/// transcript records it.
///
/// Compared without whitespace, which the box's wrapping changes. The log
/// spells three things differently (measured on 2.1.358): a slash command is
/// recorded in `<command-name>` and `<command-args>` tags, a paste in
/// `<pasted_content>` ones, which the box shows as `[Pasted text #2 +29 lines]`
/// or in full, and the number of a paste or an image moves on when the prompt
/// is put back.
fn holds_prompt(shown: &str, prompt: &str) -> bool {
    let shown = bare(shown);
    if shown.is_empty() {
        return false;
    }
    let command = typed_command(prompt);
    let mut prompt = command.as_deref().unwrap_or(prompt);
    let mut shown = shown.as_str();
    while let Some((before, pasted, after)) = split_paste(prompt) {
        let token = match pasted.matches('\n').count() {
            0 => "[Pastedtext]".to_string(),
            lines => format!("[Pastedtext+{lines}lines]"),
        };
        let Some(rest) = shown.strip_prefix(&bare(before)).and_then(|rest| {
            rest.strip_prefix(&token)
                .or_else(|| rest.strip_prefix(&bare(pasted)))
        }) else {
            return false;
        };
        shown = rest;
        prompt = after;
    }
    shown == bare(prompt)
}

/// `text` without whitespace, and without the number in `[Pasted text #1…]`
/// and `[Image #1]`.
fn bare(text: &str) -> String {
    let mut text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    for token in ["[Pastedtext#", "[Image#"] {
        let mut from = 0;
        while let Some(at) = text[from..].find(token) {
            let hash = from + at + token.len() - 1;
            let digits = text[hash + 1..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            text.replace_range(hash..hash + 1 + digits, "");
            from = hash;
        }
    }
    text
}

/// The slash command the person typed, from the tags a transcript records it
/// in.
fn typed_command(prompt: &str) -> Option<String> {
    let tag = |name: &str| {
        let (_, rest) = prompt.split_once(&format!("<{name}>"))?;
        Some(rest.split_once(&format!("</{name}>"))?.0)
    };
    if !prompt.starts_with("<command-") {
        return None;
    }
    Some(format!(
        "{} {}",
        tag("command-name")?,
        tag("command-args").unwrap_or_default()
    ))
}

/// `prompt` around its first `<pasted_content id="…">` envelope: the text
/// before it, what was pasted, and the text after it.
fn split_paste(prompt: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = prompt.split_once("<pasted_content id=\"")?;
    let (_, rest) = rest.split_once("\">\n")?;
    let (pasted, rest) = rest.split_once("\n</pasted_content")?;
    let (_, after) = rest.split_once('>')?;
    Some((before, pasted, after))
}

/// Whether `record` is Claude Code's interrupt record: a `user` record whose
/// content is one text block, exactly one of [`INTERRUPT_TEXTS`]. A person
/// typing those words is recorded as a plain string instead.
fn is_interrupt(record: &serde_json::Value) -> bool {
    record.get("type").and_then(|t| t.as_str()) == Some("user")
        && matches!(
            record.pointer("/message/content").and_then(|c| c.as_array()).map(Vec::as_slice),
            Some([block])
                if block.get("type").and_then(|t| t.as_str()) == Some("text")
                    && block
                        .get("text")
                        .and_then(|t| t.as_str())
                        .is_some_and(|text| INTERRUPT_TEXTS.contains(&text))
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// With a real second account: a transcript another user owns is refused,
    /// although this user can read it.
    #[cfg(windows)]
    #[test]
    fn another_users_transcript_is_refused_second_account() {
        let Some(other) = crate::platform::second_account::SecondAccount::create() else {
            return;
        };
        let dir = std::path::PathBuf::from(std::env::var_os("ProgramData").unwrap());
        let name =
            |who: &str| dir.join(format!("dad-transcript-{who}-{}.jsonl", std::process::id()));
        let (theirs, ours) = (name("theirs"), name("ours"));
        other
            .run(|| std::fs::write(&theirs, "{}\n"))
            .expect("the other account writes its file");
        std::fs::write(&ours, "{}\n").unwrap();
        let readable = std::fs::read_to_string(&theirs);
        let opened = [&theirs, &ours].map(|p| open_transcript(p.to_str().unwrap()).is_some());
        for file in [&theirs, &ours] {
            let _ = std::fs::remove_file(file);
        }
        assert_eq!(readable.unwrap(), "{}\n", "this user can read it");
        assert_eq!(opened, [false, true]);
    }

    fn at(second: u32) -> DateTime<Utc> {
        format!("2026-12-24T10:00:{second:02}Z").parse().unwrap()
    }

    fn record(kind: &str, second: u32, content: Value) -> Value {
        json!({"type": kind, "isSidechain": false, "timestamp": at(second),
            "message": {"role": kind, "content": content}})
    }

    fn interrupt(second: u32) -> Value {
        record(
            "user",
            second,
            json!([{"type": "text", "text": "[Request interrupted by user]"}]),
        )
    }

    fn log(records: &[Value]) -> Vec<u8> {
        records
            .iter()
            .flat_map(|r| format!("{r}\n").into_bytes())
            .collect()
    }

    /// The records an interrupt leaves count, with or without
    /// `interruptedMessageId`, under the bookkeeping Claude Code writes after
    /// them and behind a line the window cut.
    #[test]
    fn the_persons_interrupt_at_the_end_of_the_log_counts() {
        let mut with_id = interrupt(5);
        with_id["interruptedMessageId"] = json!("msg_1");
        let tool = record(
            "user",
            5,
            json!([{"type": "text", "text": "[Request interrupted by user for tool use]"}]),
        );
        for last in [interrupt(5), with_id, tool] {
            let mut sidechain = record("assistant", 7, json!([]));
            sidechain["isSidechain"] = json!(true);
            let mut meta = record("user", 7, json!("caveat"));
            meta["isMeta"] = json!(true);
            let mut tail = b"half\"}]}}\n".to_vec();
            tail.extend(log(&[
                record("assistant", 4, json!([])),
                last,
                json!({"type": "file-history-snapshot"}),
                sidechain,
                meta,
            ]));
            assert!(interrupted_since(&tail, at(3)));
        }
    }

    /// An interrupt from before the turn, one the conversation went on after,
    /// the same words typed by a person or quoted with other text, and a log
    /// with no interrupt do not.
    #[test]
    fn nothing_else_counts() {
        let words = "[Request interrupted by user]";
        for (why, records) in [
            ("before the turn", vec![interrupt(2)]),
            (
                "the person moved on",
                vec![interrupt(5), record("user", 8, json!("next"))],
            ),
            (
                "the agent went on",
                vec![interrupt(5), record("assistant", 8, json!([]))],
            ),
            ("typed", vec![record("user", 5, json!(words))]),
            (
                "quoted",
                vec![record(
                    "user",
                    5,
                    json!([{"type": "text", "text": words}, {"type": "text", "text": "?"}]),
                )],
            ),
            (
                "the agent's words",
                vec![record(
                    "assistant",
                    5,
                    json!([{"type": "text", "text": words}]),
                )],
            ),
            ("no interrupt", vec![record("user", 5, json!("hello"))]),
            ("empty", vec![]),
        ] {
            assert!(!interrupted_since(&log(&records), at(3)), "{why}");
        }
    }

    fn running(path: &str, turn: u64) -> RunningTurn {
        RunningTurn {
            pane_id: "p".into(),
            agent_id: "a".into(),
            session_id: "s".into(),
            path: path.into(),
            started_at: at(3),
            turn,
            input_seq: 0,
        }
    }

    /// A prompt starts a turn; a compaction inside it, whose end is a
    /// `Thinking` with no prompt, does not.
    #[test]
    fn a_compaction_is_part_of_the_turn_it_happens_in() {
        let turns = ClaudeTurns::default();
        let note = |event_type: &str, prompt: Option<&str>, second| {
            let mut event = json!({"session_id": "s", "agent_type": "claude_code",
                "event_type": event_type, "timestamp": at(second), "pane_id": "p",
                "agent_id": "a", "metadata": {"claude_transcript_path": "/x/s.jsonl"}});
            if let Some(prompt) = prompt {
                event["user_prompt"] = json!(prompt);
            }
            turns.note(&serde_json::from_value(event).unwrap(), 0);
            turns.running(|_, _| true)
        };
        let turn = note("thinking", Some("go"), 3);
        assert_eq!(turn, [running("/x/s.jsonl", 1)]);
        note("compacting", None, 4);
        assert_eq!(note("thinking", None, 5), turn);
        assert!(turns.still_running(&turn[0]));
        assert_eq!(note("thinking", Some("next"), 6)[0].turn, 2);
        assert!(!turns.still_running(&turn[0]));
        assert!(note("idle", None, 7).is_empty());
        assert_eq!(note("thinking", None, 8)[0].turn, 3, "none was under way");
    }

    /// A turn is looked at for [`WATCH_AFTER_INPUT`] from its start and from
    /// each input of the person's, and not between.
    #[test]
    fn a_turn_is_read_only_around_its_start_and_the_persons_input() {
        let mut watcher = InterruptWatcher::default();
        let t = Instant::now();
        let later = |n: u32| t + WATCH_AFTER_INPUT * n;
        let turn = |n| vec![running("/x/s.jsonl", n)];
        assert_eq!(watcher.due(turn(1), t, |_| 4).len(), 1);
        assert!(watcher.due(turn(1), later(1), |_| 4).is_empty());
        assert_eq!(watcher.due(turn(1), later(2), |_| 5).len(), 1, "a key");
        assert!(watcher.due(turn(1), later(3), |_| 5).is_empty());
        assert_eq!(watcher.due(turn(2), later(4), |_| 5).len(), 1, "a new turn");
        assert!(watcher.due(vec![], later(4), |_| 5).is_empty());
    }

    /// Only a regular `.jsonl` file named by an absolute path with no `..` is
    /// read, and a log that has not grown is not read again.
    #[test]
    fn only_a_plain_transcript_file_is_read_and_once_per_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, log(&[interrupt(5)])).unwrap();
        let mut watcher = InterruptWatcher::default();
        let mut look = |path: &str| {
            let due = watcher.due(vec![running(path, 1)], Instant::now(), |_| 0);
            watcher.read(due, Instant::now(), |_| None).len()
        };
        let good = path.to_str().unwrap();
        for bad in [
            "s.jsonl".to_string(),
            format!("{}/x/../s.jsonl", dir.path().display()),
            dir.path().join("missing.jsonl").display().to_string(),
            dir.path().display().to_string(),
        ] {
            assert_eq!(look(&bad), 0, "{bad}");
        }
        let link = dir.path().join("link.jsonl");
        if crate::test_links::symlink_file(&path, &link) {
            assert_eq!(look(link.to_str().unwrap()), 0, "a symlink");
        }
        assert_eq!(look(good), 1);
        assert_eq!(look(good), 0, "unchanged since");
    }

    /// Issue #2985: a prompt with no answer recorded, back in the input box
    /// with no turn running on screen, ends the turn once the person has
    /// pressed a key since it started and the screen has stood still. Without
    /// that key, with another text in the box, with the turn still running on
    /// screen, with anything recorded after the prompt or while the rows above
    /// the box change, it does not.
    #[test]
    fn a_prompt_put_back_in_the_box_ends_the_turn_after_the_persons_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let prompt = || record("user", 3, json!("write a story"));
        let answered = [prompt(), record("assistant", 4, json!([]))];
        let tool = record("user", 3, json!([{"type": "tool_result", "content": "x"}]));
        let back = Some("write a  story");
        for (why, records, seq, shown, writing, ends) in [
            ("stopped", vec![prompt()], 1, back, false, true),
            ("no key", vec![prompt()], 0, back, false, false),
            ("a draft", vec![prompt()], 1, Some("write a"), false, false),
            ("still running", vec![prompt()], 1, None, false, false),
            ("answered", answered.to_vec(), 1, back, false, false),
            ("a tool's result", vec![tool], 1, back, false, false),
            (
                "a reply being written",
                vec![prompt()],
                1,
                back,
                true,
                false,
            ),
        ] {
            std::fs::write(&path, log(&records)).unwrap();
            let mut watcher = InterruptWatcher::default();
            let start = Instant::now();
            for look in 0..6 {
                let now = start + POLL_INTERVAL * look;
                let turn = vec![running(path.to_str().unwrap(), 1)];
                let due = watcher.due(turn, now, |_| seq);
                let found = watcher.read(due, now, |_| {
                    shown.map(|text| StoppedBox {
                        text: text.to_string(),
                        above: vec![if writing { look } else { 0 }.to_string()],
                    })
                });
                let ends = ends && POLL_INTERVAL * look >= STILL_FOR;
                assert_eq!(found.len(), usize::from(ends), "{why}, look {look}");
            }
        }
    }

    /// The box's text against the prompt as Claude Code 2.1.358 recorded it,
    /// one pair for each form measured on 2026-12-25.
    #[test]
    fn the_box_is_matched_against_the_prompt_as_the_log_spells_it() {
        let command = "<command-message>story</command-message>\n\
            <command-name>/story</command-name>\n<command-args>a lighthouse</command-args>";
        let pasted = "\n\n<pasted_content id=\"ca92\">\none\ntwo\nthree\n\
            </pasted_content id=\"ca92\">\n\n summarise this";
        // An image with no text beside it is still recorded with its marker.
        let image = unanswered_prompt(&record(
            "user",
            3,
            json!([{"type": "text", "text": "[Image #1]"}, {"type": "image", "source": {}}]),
        ))
        .unwrap();
        let one_line = "\n\n<pasted_content id=\"982f\">\nword word \n\
            </pasted_content id=\"982f\">\n";
        for (shown, prompt) in [
            ("First line second line", "First line\nsecond   line"),
            ("/story a lighthouse", command),
            ("[Pasted text #2 +2 lines] summarise this", pasted),
            ("one two three summarise this", pasted),
            ("[Pasted text #12]", one_line),
            ("[Image #2] what is this", "[Image #1] what is this"),
            ("[Image #2]", &image),
        ] {
            assert!(holds_prompt(shown, prompt), "{shown:?} is {prompt:?}");
        }
        for (shown, prompt) in [
            ("", ""),
            ("First line", "First line\nsecond   line"),
            ("First line second line and more", "First line\nsecond line"),
            ("/story a ship", command),
            ("[Pasted text #2 +7 lines] summarise this", pasted),
            ("[Pasted text #2 +2 lines]", pasted),
            ("[Pasted text #2]", "word word"),
        ] {
            assert!(!holds_prompt(shown, prompt), "{shown:?} is not {prompt:?}");
        }
    }
}

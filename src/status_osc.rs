//! Agent status from the OSC 7501 terminal status signal (PRD #211).
//!
//! Some agents write their own status to their terminal as an OSC sequence:
//! `ESC ] 7501 ; state=<s>[:kind=<k>]:app=<app>[:msg=<base64>]` terminated by
//! BEL or ST. Google's Antigravity CLI (`agy`) does when `AGY_CLI_OSC7501=on`
//! is in its environment, and it is the only report `agy` makes of a
//! permission prompt and of an interrupted turn: no hook fires for either.
//!
//! The reader is agent-neutral and switched on per agent by the registry
//! ([`crate::agent_registry::AgentSpec::status_osc7501`]), which names the
//! `app` value a pane's sequences must carry, how the agent is asked to emit
//! them, and how much of them is read. Antigravity's are read for the whole
//! session. Claude Code and Codex report their sessions through hooks, so
//! theirs are read for one thing only: the question they ask before the
//! session starts, when no hook runs yet, such as whether to trust the folder
//! ([`StartupQuestion`], PRD #2905).
//!
//! Four pieces, each pure and tested here:
//!
//! * [`Osc7501Scanner`] finds the sequences in the PTY output, carried across
//!   reads. It looks only for `ESC ] 7501 ;`, so a pane whose agent has the
//!   reader off pays nothing, and one with it on pays a byte search for ESC.
//! * [`parse_body`] reads one sequence's fields. Unknown keys are ignored; a
//!   `msg` that is not valid base64 costs the message, never the signal.
//! * [`StartupQuestion`] keeps, of an agent's sequences, only the questions it
//!   waits on before its session starts, and their end.
//! * [`AuthSettle`] holds back `blocked:kind=auth`. `agy` writes it 10–60 ms
//!   before `idle` at every start, signed in or not, so showing it at once
//!   would flash Needs Input at each launch. It is shown only once it has
//!   stood for [`AUTH_SETTLE`] with no other signal after it.
//!
//! Hook events and these signals both move the card, and the daemon applies
//! both through one ordered ingestion path, so the later report wins.

use std::time::{Duration, Instant};

use crate::untrusted_text::is_bidi_format_char;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
/// The bytes after `ESC ]` that open a status sequence.
const PREFIX: &[u8] = b"7501;";
/// The most of one sequence's body the scanner keeps. The fields that decide
/// the signal come first and are short; a `done` carries the whole final reply
/// as base64, which can be long and is not needed, so a longer body keeps its
/// head and loses its `msg`.
pub const MAX_BODY_BYTES: usize = 4096;
/// The most of a decoded message a card is given, in characters.
pub const MAX_MESSAGE_CHARS: usize = 300;
/// How long `blocked:kind=auth` must stand before it is shown. Measured, the
/// launch transient is followed by `idle` within 60 ms; this leaves the daemon
/// a wide margin on a loaded machine while a real sign-in prompt, which waits
/// on the user, still shows within a couple of seconds.
pub const AUTH_SETTLE: Duration = Duration::from_millis(1500);
/// What a terminal that reads OSC 7501 answers an agent that asks (`ESC ]
/// 7501 ; ?`, [`Osc7501Scanner::take_query`]): the states and kinds the deck
/// reads, as the protocol spells the answer. Claude Code reports nothing until
/// it has it. Ended by ST rather than BEL: a BEL is also the byte of `Ctrl+G`,
/// which the deck's input-box check tracks.
pub const QUERY_REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";
/// [`QUERY_REPLY`] for an agent that is answered before it asks
/// ([`QueryReply::Ahead`]): what the deck reads of its startup question, and no
/// more, because a longer answer takes longer to go in.
pub const AHEAD_REPLY: &[u8] = b"\x1b]7501;?:states=blocked:kinds=permission\x1b\\";

/// An answer the deck owes an agent's support query
/// ([`Osc7501Scanner::take_query`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryReply {
    /// It asked.
    Asked,
    /// It is about to ask, in a terminal that would get ahead of the answer
    /// ([`crate::agent_registry::StatusOsc7501::before_query`]).
    Ahead,
}

impl QueryReply {
    /// The answer as it is written into a pane's input.
    ///
    /// On Windows that is not the reply itself: ConPTY's input parser drops an
    /// OSC sequence. So each character goes as the key event ConPTY reads one
    /// from (win32 input mode), and a program that reads its console's input as
    /// VT gets the characters.
    pub fn input(self) -> Vec<u8> {
        match self {
            #[cfg(windows)]
            Self::Asked => as_key_events(QUERY_REPLY, true),
            #[cfg(not(windows))]
            Self::Asked => QUERY_REPLY.to_vec(),
            Self::Ahead => as_key_events(AHEAD_REPLY, false),
        }
    }
}

/// `text` as win32 input mode key events (`CSI Vk ; Sc ; Uc ; Kd ; Cs ; Rc _`),
/// a press for each byte, and a release with `releases`, with no virtual key: it
/// is the character that counts, and the press carries it. Each event is 16
/// bytes long, so a reader that takes its input 256 or 4096 bytes at a time cuts
/// none of a reply it reads from the start: conhost can take an ESC at the end
/// of what it read for the key.
fn as_key_events(text: &[u8], releases: bool) -> Vec<u8> {
    text.iter()
        .flat_map(|c| {
            let mut event = format!("\x1b[0;0;{c:03};1;0;1_");
            if releases {
                event.push_str(&format!("\x1b[0;0;{c:03};0;0;1_"));
            }
            event.into_bytes()
        })
        .collect()
}

/// The card's words for an agent waiting to be told whether to trust the
/// folder it was started in, whatever words (or none) the agent reports it
/// with. Antigravity's own.
pub const TRUST_QUESTION: &str = "Trust this folder?";

/// What a status sequence says the agent is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OscState {
    Working,
    Idle,
    /// The turn's end, carrying its reply. `agy` also writes it after an
    /// interrupt, so it reads as Idle and nothing more.
    Done,
    Error,
    Blocked,
    /// `clear`: the record of an earlier report is taken back. Read only of a
    /// [`StartupQuestion`], whose end it is.
    Clear,
    /// The first `idle` of an agent nothing else announces, with no question
    /// up ([`Osc7501Scanner::announcing_ready`]). No sequence says it.
    Ready,
}

impl OscState {
    fn parse(value: &[u8]) -> Option<Self> {
        Some(match value {
            b"working" => Self::Working,
            b"idle" => Self::Idle,
            b"done" => Self::Done,
            b"error" => Self::Error,
            b"blocked" => Self::Blocked,
            b"clear" => Self::Clear,
            _ => return None,
        })
    }
}

/// One status sequence, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OscSignal {
    pub state: OscState,
    /// `kind` of a `blocked`: `permission`, `question` or `auth` as measured.
    pub kind: Option<String>,
    pub app: Option<String>,
    /// The decoded `msg`, made safe to show ([`clean_message`]); `None` when
    /// absent, not valid base64, or cut by [`MAX_BODY_BYTES`].
    pub msg: Option<String>,
}

/// What a signal does to a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusUpdate {
    Working,
    Idle,
    /// Its prompt is up, before any hook of its ran.
    Ready,
    /// Error, with the agent's message when it gave one.
    Error(Option<String>),
    /// Needs Input, with what the agent is waiting on when it said.
    NeedsInput(Option<String>),
    /// Needs Input on a permission prompt (`blocked:kind=permission`), with
    /// the agent's question when it gave one: the daemon may offer that
    /// question's menu to be answered ([`crate::question::antigravity_permission`]).
    Permission(Option<String>),
}

impl OscSignal {
    /// Whether this is the start-up sign-in signal [`AuthSettle`] holds back.
    pub fn is_auth(&self) -> bool {
        self.state == OscState::Blocked && self.kind.as_deref() == Some("auth")
    }

    /// The card update this signal maps to.
    pub fn update(&self) -> StatusUpdate {
        match self.state {
            OscState::Working => StatusUpdate::Working,
            OscState::Idle | OscState::Done | OscState::Clear => StatusUpdate::Idle,
            OscState::Ready => StatusUpdate::Ready,
            OscState::Error => StatusUpdate::Error(self.msg.clone()),
            OscState::Blocked if self.kind.as_deref() == Some("permission") => {
                StatusUpdate::Permission(self.msg.clone())
            }
            OscState::Blocked => StatusUpdate::NeedsInput(self.msg.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Ground,
    /// Saw ESC.
    Esc,
    /// Saw `ESC ]` and this many bytes of [`PREFIX`].
    Prefix(usize),
    /// Inside the body.
    Body,
    /// Saw ESC inside the body: `\` ends it (ST), anything else abandons it.
    BodyEsc,
}

/// Finds OSC 7501 status sequences in output delivered in arbitrary chunks,
/// keeping only those whose `app` is the one it was made for.
#[derive(Debug, Clone)]
pub struct Osc7501Scanner {
    app: &'static str,
    phase: Phase,
    body: Vec<u8>,
    truncated: bool,
    /// Set for an agent whose sequences are read for its startup question
    /// alone.
    startup: Option<StartupQuestion>,
    /// Whether the agent's support query is to be answered, and whether one
    /// has been read since [`Self::take_query`].
    answers: bool,
    asked: Option<QueryReply>,
    /// What the agent writes before it asks, where the answer has to be on its
    /// way by then ([`crate::agent_registry::StatusOsc7501::before_query`]).
    /// Taken when it is read: the query after it is answered already.
    announces: Option<&'static [u8]>,
    /// The last bytes read, where `announces` may have begun.
    tail: Vec<u8>,
    /// The next query was answered before it was asked.
    answered_ahead: bool,
}

impl Osc7501Scanner {
    pub fn new(app: &'static str) -> Self {
        Self {
            app,
            phase: Phase::Ground,
            body: Vec::new(),
            truncated: false,
            startup: None,
            answers: false,
            asked: None,
            announces: None,
            tail: Vec::new(),
            answered_ahead: false,
        }
    }

    /// The scanner `osc` asks for.
    pub fn for_agent(osc: &crate::agent_registry::StatusOsc7501) -> Self {
        Self::for_agent_in(osc, cfg!(windows))
    }

    /// [`Self::for_agent`] for a pane whose terminal is ConPTY, or one whose
    /// terminal answers nothing before the deck does.
    fn for_agent_in(osc: &crate::agent_registry::StatusOsc7501, conpty: bool) -> Self {
        Self {
            startup: osc.startup_only.then(StartupQuestion::default),
            answers: osc.answers_query,
            announces: osc.before_query.filter(|_| conpty && osc.answers_query),
            ..Self::new(osc.app)
        }
    }

    /// PRD #2662: also say when the agent first reports `idle` with none of
    /// its startup questions up. For an agent whose first hook comes with its
    /// first prompt and which runs without the deck's wrapper, which says so
    /// otherwise.
    pub fn announcing_ready(mut self) -> Self {
        if let Some(startup) = &mut self.startup {
            startup.announces_ready = true;
        }
        self
    }

    /// Whether this reads an agent's startup question alone.
    pub fn reads_startup_question(&self) -> bool {
        self.startup.is_some()
    }

    /// Whether the agent says it is past its startup questions: it reported a
    /// state of its own with none up. Not what [`Self::session_started`] says:
    /// the hook of an agent that was declined and exited says that too. `None`
    /// when this does not read an agent's startup questions.
    pub fn startup_over(&self) -> Option<bool> {
        self.startup.as_ref().map(|startup| startup.ready)
    }

    /// The agent's session started, as its first hook says: no further startup
    /// question is read and no query answered. A question still up is read to
    /// its end, so this ends none.
    pub fn session_started(&mut self) {
        if let Some(startup) = &mut self.startup {
            startup.over = true;
        }
    }

    /// The answer owed to the agent that has asked, since the last call, if its
    /// terminal reads these sequences, or is about to.
    pub fn take_query(&mut self) -> Option<QueryReply> {
        self.asked.take()
    }

    /// Scan `data`, carrying a sequence open at its end into the next call,
    /// and push each complete sequence for this scanner's app onto `out`, in
    /// byte order.
    pub fn scan(&mut self, data: &[u8], out: &mut Vec<OscSignal>) {
        self.look_for_announcement(data);
        let mut i = 0;
        while i < data.len() {
            if self.phase == Phase::Ground {
                match data[i..].iter().position(|&b| b == ESC) {
                    Some(at) => {
                        i += at + 1;
                        self.phase = Phase::Esc;
                    }
                    None => return,
                }
                continue;
            }
            let byte = data[i];
            i += 1;
            self.step(byte, out);
        }
    }

    /// Read `data` for what the agent writes before it asks.
    fn look_for_announcement(&mut self, data: &[u8]) {
        let Some(announces) = self.announces else {
            return;
        };
        if self.startup.as_ref().is_some_and(|s| s.over) {
            self.announces = None;
            return;
        }
        self.tail.extend_from_slice(data);
        if self.tail.windows(announces.len()).any(|w| w == announces) {
            self.announces = None;
            self.tail = Vec::new();
            self.asked = Some(QueryReply::Ahead);
            self.answered_ahead = true;
        } else {
            let past = self.tail.len().saturating_sub(announces.len() - 1);
            self.tail.drain(..past);
        }
    }

    fn step(&mut self, byte: u8, out: &mut Vec<OscSignal>) {
        self.phase = match self.phase {
            Phase::Ground => {
                if byte == ESC {
                    Phase::Esc
                } else {
                    Phase::Ground
                }
            }
            Phase::Esc => match byte {
                b']' => Phase::Prefix(0),
                ESC => Phase::Esc,
                _ => Phase::Ground,
            },
            Phase::Prefix(matched) => {
                if byte == PREFIX[matched] {
                    if matched + 1 == PREFIX.len() {
                        self.body.clear();
                        self.truncated = false;
                        Phase::Body
                    } else {
                        Phase::Prefix(matched + 1)
                    }
                } else if byte == ESC {
                    Phase::Esc
                } else {
                    Phase::Ground
                }
            }
            Phase::Body => match byte {
                BEL => {
                    self.finish(out);
                    Phase::Ground
                }
                ESC => Phase::BodyEsc,
                // CAN and SUB cancel a control string; any other C0 control
                // is not part of a well-formed body either.
                0x00..=0x1f => Phase::Ground,
                _ => {
                    if self.body.len() < MAX_BODY_BYTES {
                        self.body.push(byte);
                    } else {
                        self.truncated = true;
                    }
                    Phase::Body
                }
            },
            Phase::BodyEsc => {
                if byte == b'\\' {
                    self.finish(out);
                    Phase::Ground
                } else {
                    // The ESC began another sequence: read this byte as its
                    // second.
                    self.phase = Phase::Esc;
                    return self.step(byte, out);
                }
            }
        };
    }

    fn finish(&mut self, out: &mut Vec<OscSignal>) {
        let body = std::mem::take(&mut self.body);
        let truncated = std::mem::take(&mut self.truncated);
        if body == b"?" {
            if std::mem::take(&mut self.answered_ahead) {
                return;
            }
            // Asked without the announcement: it can come no more.
            self.announces = None;
            if self.answers && self.startup.as_ref().is_none_or(|s| !s.over) {
                self.asked = Some(QueryReply::Asked);
            }
            return;
        }
        let Some(signal) = parse_body(&body, truncated) else {
            return;
        };
        let own = signal.app.as_deref() == Some(self.app);
        match &mut self.startup {
            // A `clear` need not name the app whose record it takes back.
            Some(startup) if own || (signal.state == OscState::Clear && signal.app.is_none()) => {
                out.extend(startup.read(signal, record_id(&body)));
            }
            None if own && signal.state != OscState::Clear => out.push(signal),
            _ => {}
        }
    }
}

/// PRD #2905: of the sequences of an agent that reports its session through
/// hooks, the questions it waits on before that session starts, when no hook
/// runs: Claude Code and Codex ask whether to trust a folder they have not
/// started in before, and Codex also whether to update itself and whether to
/// trust new hooks.
///
/// `blocked` raises a question, and a `clear` of its record, or another state
/// for the same record, ends it; with an earlier question still up, the card
/// is told of that one again. The agent's own state at the root says the
/// session has started, and ends every question still up; so does any other
/// state once no question is left, and the agent's first hook
/// ([`Osc7501Scanner::session_started`]) says so too: from there on the
/// agent's hooks are its status, and no question is raised.
///
/// Measured on Claude Code 2.1.353 at its trust question and on Codex 0.178.0
/// at all three of its own (`startup/update`, `startup/trust` and
/// `startup/hooks`, asked in that order): `blocked` when the question is
/// drawn, `clear` when it is answered either way, and the root `idle` once the
/// last one is answered. Codex wrote nothing at its root while a question of
/// its was up, each held once for over 50 seconds.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct StartupQuestion {
    /// The questions on screen and the records they are under (`None` for the
    /// root), oldest first, at most [`MAX_STARTUP_QUESTIONS`].
    waiting: Vec<(Option<String>, OscSignal)>,
    /// The session started.
    over: bool,
    /// The agent's own state said so, no hook.
    ready: bool,
    /// Whether that is reported ([`Osc7501Scanner::announcing_ready`]).
    announces_ready: bool,
}

/// The most questions a [`StartupQuestion`] remembers; a further one takes the
/// oldest's place. No agent was seen to ask two at once, and output can print
/// any number.
const MAX_STARTUP_QUESTIONS: usize = 4;

impl StartupQuestion {
    /// What of `signal`, a report of record `id`, the card is told.
    fn read(&mut self, mut signal: OscSignal, id: Option<String>) -> Option<OscSignal> {
        if signal.state == OscState::Blocked {
            if self.over {
                return None;
            }
            if id.as_deref() == Some("startup/trust")
                || signal
                    .msg
                    .as_deref()
                    .is_some_and(|msg| msg.eq_ignore_ascii_case("trust this folder"))
            {
                signal.msg = Some(TRUST_QUESTION.to_string());
            }
            self.waiting.retain(|(asked, _)| *asked != id);
            if self.waiting.len() == MAX_STARTUP_QUESTIONS {
                self.waiting.remove(0);
            }
            self.waiting.push((id, signal.clone()));
            return Some(signal);
        }
        let asked = self.waiting.len();
        let first_idle = self.announces_ready
            && !self.over
            && asked == 0
            && (signal.state, &id) == (OscState::Idle, &None);
        self.waiting
            .retain(|(asked, _)| !ends_question(signal.state, id.as_deref(), asked.as_deref()));
        if self.waiting.is_empty() {
            self.ready |= signal.state != OscState::Clear;
            self.over |= self.ready;
        }
        if first_idle {
            signal.state = OscState::Ready;
            return Some(signal);
        }
        if self.waiting.len() == asked {
            return None;
        }
        if let Some((_, earlier)) = self.waiting.last() {
            return Some(earlier.clone());
        }
        // A root `error` too: neither agent was seen to write one here, and an
        // Error shown for it could stay for the session of a Codex whose hooks
        // are untrusted, since its wrapper's output frames do not end one.
        signal.state = OscState::Clear;
        signal.kind = None;
        signal.msg = None;
        Some(signal)
    }
}

/// Whether `state`, anything but `blocked`, reported for record `id` ends the
/// question under record `asked`.
fn ends_question(state: OscState, id: Option<&str>, asked: Option<&str>) -> bool {
    match (state, id) {
        // A clear of the root takes every question, and so does the agent's
        // own state there: each question measured ([`StartupQuestion`]) was
        // taken back before it. So a question something else printed ends with
        // it, also where the agent's hooks never report (Codex with them
        // untrusted).
        (_, None) => true,
        // A clear takes its record and every record under it.
        (OscState::Clear, Some(cleared)) => asked.is_some_and(|asked| {
            asked
                .strip_prefix(cleared)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        }),
        _ => id == asked,
    }
}

/// The `id` of the record a sequence's body reports, `None` for the root.
fn record_id(body: &[u8]) -> Option<String> {
    body.split(|&b| b == b':')
        .filter_map(|field| field.strip_prefix(b"id="))
        .next_back()
        .map(|id| String::from_utf8_lossy(id).into_owned())
}

/// Read one sequence's body: colon-separated `key=value` fields. `None` when it
/// names no state this reader knows (the `?` enablement probe among them).
/// `truncated` says the body was cut, so its `msg` is not decoded.
pub fn parse_body(body: &[u8], truncated: bool) -> Option<OscSignal> {
    let mut state = None;
    let mut kind = None;
    let mut app = None;
    let mut msg = None;
    for field in body.split(|&b| b == b':') {
        let Some(eq) = field.iter().position(|&b| b == b'=') else {
            continue;
        };
        let (key, value) = (&field[..eq], &field[eq + 1..]);
        match key {
            b"state" => state = OscState::parse(value),
            b"kind" => kind = Some(String::from_utf8_lossy(value).into_owned()),
            b"app" => app = Some(String::from_utf8_lossy(value).into_owned()),
            b"msg" if !truncated => {
                msg = decode_base64(value)
                    .map(|bytes| clean_message(&String::from_utf8_lossy(&bytes)))
                    .filter(|text| !text.is_empty());
            }
            _ => {}
        }
    }
    Some(OscSignal {
        state: state?,
        kind,
        app,
        msg,
    })
}

/// Agent text as a card may show it: control and bidirectional-formatting
/// characters dropped ([`crate::untrusted_text::strip_control_and_bidi`]),
/// whitespace runs folded to one space, at most [`MAX_MESSAGE_CHARS`].
pub fn clean_message(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_control() || is_bidi_format_char(c) {
            continue;
        }
        if space {
            if count == MAX_MESSAGE_CHARS {
                break;
            }
            out.push(' ');
            count += 1;
            space = false;
        }
        if count == MAX_MESSAGE_CHARS {
            break;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// Standard-alphabet base64, padded or not. `None` for any other byte, or a
/// length no encoding produces.
pub fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    fn value(b: u8) -> Option<u32> {
        Some(match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let trimmed = match input {
        [rest @ .., b'=', b'='] => rest,
        [rest @ .., b'='] => rest,
        all => all,
    };
    if trimmed.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    for chunk in trimmed.chunks(4) {
        let mut acc = 0u32;
        for &b in chunk {
            acc = (acc << 6) | value(b)?;
        }
        match chunk.len() {
            4 => out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]),
            3 => out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]),
            2 => out.push((acc >> 4) as u8),
            _ => return None,
        }
    }
    Some(out)
}

/// Holds back one pane's `blocked:kind=auth` until it has stood for
/// [`AUTH_SETTLE`] (see the module docs). Every other signal goes straight
/// through and discards a held one.
#[derive(Debug, Default, Clone)]
pub struct AuthSettle {
    /// The held signal: when it is due, when it was seen, and its message.
    held: Option<(Instant, Instant, Option<String>)>,
}

impl AuthSettle {
    /// Take in `signal`, seen at `now`: the update to apply now, if any.
    pub fn signal(&mut self, signal: &OscSignal, now: Instant) -> Option<StatusUpdate> {
        if signal.is_auth() {
            // A repeat keeps the first one's clock: it has stood since then.
            if self.held.is_none() {
                self.held = Some((now + AUTH_SETTLE, now, signal.msg.clone()));
            }
            return None;
        }
        self.held = None;
        Some(signal.update())
    }

    /// When the held signal is due, if one is held.
    pub fn due_at(&self) -> Option<Instant> {
        self.held.as_ref().map(|(at, _, _)| *at)
    }

    /// The held signal's update, once it is due at `now`, with when it was
    /// seen: the instant it is ordered against hook events by.
    pub fn poll(&mut self, now: Instant) -> Option<(StatusUpdate, Instant)> {
        match &self.held {
            Some((at, _, _)) if *at <= now => {
                let (_, seen, msg) = self.held.take()?;
                Some((StatusUpdate::NeedsInput(msg), seen))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reply's key events, read back, are its bytes in order, each pressed
    /// and then released, in events of one length.
    #[test]
    fn a_reply_as_key_events_spells_the_same_bytes() {
        let events = as_key_events(QUERY_REPLY, true);
        assert_eq!(events.len(), QUERY_REPLY.len() * 32);
        for (pair, byte) in events.chunks(32).zip(QUERY_REPLY) {
            for (event, down) in pair.chunks(16).zip(["1", "0"]) {
                let event = std::str::from_utf8(event).unwrap();
                let fields: Vec<&str> = event
                    .strip_prefix("\x1b[")
                    .and_then(|e| e.strip_suffix('_'))
                    .expect("one whole event")
                    .split(';')
                    .collect();
                assert_eq!(fields[2].parse::<u8>().unwrap(), *byte);
                assert_eq!(
                    [fields[0], fields[1], fields[3], fields[4], fields[5]],
                    ["0", "0", down, "0", "1"]
                );
            }
        }
        // The presses alone, which are what a program reads.
        let presses: Vec<u8> = events
            .chunks(32)
            .flat_map(|pair| &pair[..16])
            .copied()
            .collect();
        assert_eq!(as_key_events(QUERY_REPLY, false), presses);
    }

    fn scan_all(chunks: &[&[u8]]) -> Vec<OscSignal> {
        let mut scanner = Osc7501Scanner::new("antigravity");
        let mut out = Vec::new();
        for chunk in chunks {
            scanner.scan(chunk, &mut out);
        }
        out
    }

    const PERMISSION: &[u8] = b"\x1b]7501;state=blocked:kind=permission:app=antigravity:msg=QXBwcm92ZSBCYXNoOiBybSAtZiBwcm9iZS50eHQ=\x07";

    #[test]
    fn a_well_formed_sequence_is_read_with_its_decoded_message() {
        let mut bytes = b"before ".to_vec();
        bytes.extend_from_slice(PERMISSION);
        bytes.extend_from_slice(b" after\x1b]7501;state=idle:app=antigravity\x07");
        let signals = scan_all(&[&bytes]);
        assert_eq!(
            signals,
            vec![
                OscSignal {
                    state: OscState::Blocked,
                    kind: Some("permission".into()),
                    app: Some("antigravity".into()),
                    msg: Some("Approve Bash: rm -f probe.txt".into()),
                },
                OscSignal {
                    state: OscState::Idle,
                    kind: None,
                    app: Some("antigravity".into()),
                    msg: None,
                },
            ]
        );
        assert_eq!(
            signals[0].update(),
            StatusUpdate::Permission(Some("Approve Bash: rm -f probe.txt".into()))
        );
        assert_eq!(signals[1].update(), StatusUpdate::Idle);
    }

    #[test]
    fn every_captured_sequence_maps_to_its_status() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/antigravity/osc7501-sequences.json"
        ))
        .unwrap();
        for sequence in fixture["sequences"].as_array().unwrap() {
            let bytes = sequence["bytes"].as_str().unwrap().as_bytes();
            let signals = scan_all(&[bytes]);
            let state = sequence["state"].as_str().unwrap();
            if state == "?" {
                assert!(signals.is_empty(), "the probe is not a status");
                continue;
            }
            assert_eq!(signals.len(), 1, "{bytes:?}");
            assert_eq!(
                signals[0].msg.as_deref(),
                sequence["msg_decoded"].as_str(),
                "{bytes:?}"
            );
            assert_eq!(signals[0].kind.as_deref(), sequence["kind"].as_str());
        }
    }

    #[test]
    fn unknown_keys_and_fields_without_a_value_are_ignored() {
        let signals = scan_all(&[
            b"\x1b]7501;id=7:state=error:progress=50:bare:app=antigravity:msg=Qm9vbQ==\x07",
        ]);
        assert_eq!(signals.len(), 1);
        assert_eq!(
            signals[0].update(),
            StatusUpdate::Error(Some("Boom".into()))
        );
    }

    #[test]
    fn bad_base64_costs_the_message_not_the_signal() {
        let signals = scan_all(&[b"\x1b]7501;state=error:app=antigravity:msg=not*base64\x07"]);
        assert_eq!(signals.len(), 1);
        assert_eq!(signals[0].update(), StatusUpdate::Error(None));
        assert_eq!(decode_base64(b"QQ"), Some(b"A".to_vec()));
        assert_eq!(decode_base64(b"QUI="), Some(b"AB".to_vec()));
        assert_eq!(decode_base64(b"Q"), None);
    }

    #[test]
    fn a_sequence_split_across_reads_is_still_read() {
        for split in 1..PERMISSION.len() {
            let signals = scan_all(&[&PERMISSION[..split], &PERMISSION[split..]]);
            assert_eq!(signals.len(), 1, "split at {split}");
            assert_eq!(
                signals[0].msg.as_deref(),
                Some("Approve Bash: rm -f probe.txt")
            );
        }
        let one_byte_reads: Vec<&[u8]> = PERMISSION.chunks(1).collect();
        assert_eq!(scan_all(&one_byte_reads).len(), 1);
    }

    #[test]
    fn st_terminates_a_sequence_like_bel() {
        let signals = scan_all(&[b"\x1b]7501;state=working:app=antigravity\x1b\\"]);
        assert_eq!(signals.len(), 1);
        assert_eq!(signals[0].update(), StatusUpdate::Working);
    }

    #[test]
    fn another_app_another_osc_and_an_abandoned_sequence_report_nothing() {
        assert!(scan_all(&[b"\x1b]7501;state=idle:app=someone-else\x07"]).is_empty());
        assert!(scan_all(&[b"\x1b]7502;state=idle:app=antigravity\x07"]).is_empty());
        assert!(scan_all(&[b"\x1b]0;title state=idle:app=antigravity\x07"]).is_empty());
        assert!(scan_all(&[b"\x1b]7501;state=idle:app=antigravity\x18\x07"]).is_empty());
        // An ESC that abandons one sequence can open the next.
        let signals =
            scan_all(&[b"\x1b]7501;state=idle\x1b]7501;state=working:app=antigravity\x07"]);
        assert_eq!(signals.len(), 1);
        assert_eq!(signals[0].update(), StatusUpdate::Working);
    }

    #[test]
    fn a_long_body_keeps_its_state_and_loses_its_message() {
        let mut bytes = b"\x1b]7501;state=done:app=antigravity:msg=".to_vec();
        bytes.extend(std::iter::repeat_n(b'Q', MAX_BODY_BYTES * 2));
        bytes.push(BEL);
        let signals = scan_all(&[&bytes]);
        assert_eq!(signals.len(), 1);
        assert_eq!(signals[0].update(), StatusUpdate::Idle);
        assert_eq!(signals[0].msg, None);
    }

    #[test]
    fn a_message_is_cleaned_and_bounded() {
        assert_eq!(clean_message("  a\u{1b}[31m\n\tb  "), "a[31m b");
        assert_eq!(clean_message("a\u{202e}b \u{2066}\u{200f}c"), "ab c");
        assert_eq!(
            clean_message(&"x".repeat(MAX_MESSAGE_CHARS * 2))
                .chars()
                .count(),
            MAX_MESSAGE_CHARS
        );
    }

    fn signal(state: OscState, kind: Option<&str>) -> OscSignal {
        OscSignal {
            state,
            kind: kind.map(str::to_string),
            app: Some("antigravity".into()),
            msg: kind.map(|_| "Sign in required".to_string()),
        }
    }

    #[test]
    fn the_launch_auth_transient_never_shows_and_a_standing_one_does() {
        let start = Instant::now();
        let mut settle = AuthSettle::default();
        assert_eq!(
            settle.signal(&signal(OscState::Blocked, Some("auth")), start),
            None
        );
        assert_eq!(settle.poll(start + Duration::from_millis(60)), None);
        assert_eq!(
            settle.signal(
                &signal(OscState::Idle, None),
                start + Duration::from_millis(60)
            ),
            Some(StatusUpdate::Idle)
        );
        assert_eq!(settle.due_at(), None);
        assert_eq!(settle.poll(start + AUTH_SETTLE * 2), None);

        assert_eq!(
            settle.signal(&signal(OscState::Blocked, Some("auth")), start),
            None
        );
        assert_eq!(settle.due_at(), Some(start + AUTH_SETTLE));
        // A repeat does not restart the clock.
        assert_eq!(
            settle.signal(
                &signal(OscState::Blocked, Some("auth")),
                start + Duration::from_millis(500)
            ),
            None
        );
        assert_eq!(
            settle.poll(start + AUTH_SETTLE - Duration::from_millis(1)),
            None
        );
        assert_eq!(
            settle.poll(start + AUTH_SETTLE),
            Some((
                StatusUpdate::NeedsInput(Some("Sign in required".into())),
                start
            )),
            "the held signal is ordered by when it was first seen"
        );
        assert_eq!(settle.due_at(), None);
    }

    #[test]
    fn a_permission_prompt_is_not_held_back() {
        let mut settle = AuthSettle::default();
        assert_eq!(
            settle.signal(
                &signal(OscState::Blocked, Some("permission")),
                Instant::now()
            ),
            Some(StatusUpdate::Permission(Some("Sign in required".into())))
        );
    }

    /// Everything `scanner` hands on from `bytes`, as card updates.
    fn updates(scanner: &mut Osc7501Scanner, bytes: &[u8]) -> Vec<StatusUpdate> {
        let mut out = Vec::new();
        scanner.scan(bytes, &mut out);
        out.iter().map(OscSignal::update).collect()
    }

    fn startup_scanner(agent: &crate::event::AgentType) -> Osc7501Scanner {
        Osc7501Scanner::for_agent(&crate::agent_registry::spec(agent).status_osc7501.unwrap())
    }

    /// PRD #2828: what Claude Code 2.1.358 writes as it starts, up to its query.
    const CLAUDE_ASKS: [&[u8]; 3] = [
        b"\x1b[r\x1b[?25h",
        b"\x1b[?25l\x1b[?2004h\x1b[?2031h\x1b[?1004h",
        b"\x1b[>0q\x1b[?u\x1b]7501;?\x07",
    ];

    /// PRD #2828: ConPTY answers the query after Claude Code's own itself, so
    /// there the answer goes ahead of the question, once, however the output is
    /// cut. Elsewhere it waits for the question.
    #[test]
    fn claude_codes_query_is_answered_ahead_only_in_conpty() {
        let osc = crate::agent_registry::spec(&crate::event::AgentType::ClaudeCode)
            .status_osc7501
            .unwrap();
        let asked = |conpty: bool, chunks: &[&[u8]]| -> Vec<Option<QueryReply>> {
            let mut scanner = Osc7501Scanner::for_agent_in(&osc, conpty);
            chunks
                .iter()
                .map(|chunk| {
                    scanner.scan(chunk, &mut Vec::new());
                    scanner.take_query()
                })
                .collect()
        };
        let (ahead, on_asking) = (Some(QueryReply::Ahead), Some(QueryReply::Asked));
        assert_eq!(asked(true, &CLAUDE_ASKS), [None, ahead, None]);
        assert_eq!(asked(false, &CLAUDE_ASKS), [None, None, on_asking]);

        let whole = CLAUDE_ASKS.concat();
        for at in 1..whole.len() {
            let answers = asked(true, &[&whole[..at], &whole[at..]]);
            assert_eq!(answers.iter().flatten().count(), 1, "cut at {at}");
        }
        // Asked again, it is answered again; and a query nothing announced is
        // answered when it comes.
        let query = CLAUDE_ASKS[2];
        assert_eq!(asked(true, &[&whole, query]), [ahead, on_asking]);
        assert_eq!(asked(true, &[query, CLAUDE_ASKS[1]]), [on_asking, None]);
        // A shell turns bracketed paste on too, and asks nothing.
        assert_eq!(asked(true, &[b"\x1b[?2004h$ \x1b[?2004h"]), [None]);

        let mut started = Osc7501Scanner::for_agent_in(&osc, true);
        started.session_started();
        started.scan(&whole, &mut Vec::new());
        assert_eq!(started.take_query(), None, "its session runs");
    }

    fn asks_trust() -> StatusUpdate {
        StatusUpdate::Permission(Some(TRUST_QUESTION.into()))
    }

    /// The bytes Claude Code 2.1.353 writes at its folder-trust question, once
    /// its query is answered.
    const CLAUDE_TRUST: &[u8] =
        b"\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=dHJ1c3QgdGhpcyBmb2xkZXI=\x07";
    /// The same of Codex 0.178.0, which names the record and gives no message.
    const CODEX_TRUST: &[u8] =
        b"\x1b]7501;state=blocked:app=codex:kind=permission:id=startup/trust\x1b\\";

    /// Scenario: Claude Code asks whether its terminal reads its status, then
    /// reports its folder-trust question, its answer and its session, and
    /// after that a permission prompt. The query is to be answered, the
    /// question reads `Trust this folder?`, the answer ends it, and nothing
    /// after the session started is read.
    #[test]
    fn claude_code_is_read_for_its_trust_question_alone() {
        let mut scanner = startup_scanner(&crate::event::AgentType::ClaudeCode);
        assert_eq!(scanner.take_query(), None);
        assert!(updates(&mut scanner, b"\x1b]7501;?\x07").is_empty());
        assert_eq!(scanner.take_query(), Some(QueryReply::Asked));
        assert_eq!(scanner.take_query(), None, "one query is answered once");
        assert_eq!(updates(&mut scanner, CLAUDE_TRUST), vec![asks_trust()]);
        assert_eq!(
            updates(&mut scanner, b"\x1b]7501;state=clear\x07"),
            vec![StatusUpdate::Idle]
        );
        assert!(updates(&mut scanner, b"\x1b]7501;state=idle:app=claude-code\x07").is_empty());
        assert!(
            updates(&mut scanner, CLAUDE_TRUST).is_empty(),
            "its hooks report a question of the session's"
        );
        assert!(updates(&mut scanner, b"\x1b]7501;?\x07").is_empty());
        assert_eq!(scanner.take_query(), None);
    }

    /// PRD #2662: a Codex no wrapper announces says itself, once, that its
    /// prompt is up; not after a question of its or a hook, which put it on
    /// its card, and not where a wrapper runs it.
    #[test]
    fn an_unwrapped_codexs_first_idle_says_its_prompt_is_up() {
        let read = |mut scanner: Osc7501Scanner, text: &str| {
            let mut out = Vec::new();
            scanner.scan(text.as_bytes(), &mut out);
            out.iter().map(OscSignal::update).collect::<Vec<_>>()
        };
        let codex = || startup_scanner(&crate::event::AgentType::Codex);
        let idle = "\x1b]7501;state=idle:app=codex\x07";
        let twice = format!("{idle}{idle}");
        assert_eq!(
            read(codex().announcing_ready(), &twice),
            [StatusUpdate::Ready]
        );
        assert_eq!(read(codex(), &twice), []);
        let mut started = codex().announcing_ready();
        started.session_started();
        assert_eq!(read(started, idle), []);
        let asked = format!(
            "\x1b]7501;state=blocked:id=startup/trust:app=codex\x07\
             \x1b]7501;state=clear:id=startup/trust:app=codex\x07{idle}{idle}"
        );
        let said = read(codex().announcing_ready(), &asked);
        assert_eq!(said[1..], [StatusUpdate::Idle, StatusUpdate::Ready]);
    }

    /// Scenario: Codex reports its folder-trust question under a record of its
    /// own, with no query and no message. Another record's `clear` and another
    /// agent's `idle` leave the question up; its own `clear` ends it.
    #[test]
    fn codex_trust_question_ends_with_its_own_record() {
        let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
        assert_eq!(updates(&mut scanner, CODEX_TRUST), vec![asks_trust()]);
        for other in [
            b"\x1b]7501;state=clear:id=start\x1b\\".as_slice(),
            b"\x1b]7501;state=clear:id=startup/hooks\x1b\\",
            b"\x1b]7501;state=idle:app=opencode\x1b\\",
        ] {
            assert!(updates(&mut scanner, other).is_empty(), "{other:?}");
        }
        assert_eq!(
            updates(
                &mut scanner,
                b"\x1b]7501;state=clear:id=startup/trust\x1b\\"
            ),
            vec![StatusUpdate::Idle]
        );
        assert_eq!(
            updates(&mut scanner, CODEX_TRUST),
            vec![asks_trust()],
            "a second question before the session starts"
        );
        assert_eq!(
            updates(&mut scanner, b"\x1b]7501;state=clear:id=startup\x1b\\"),
            vec![StatusUpdate::Idle],
            "a clear takes the records under it"
        );
    }

    /// Scenario: Codex asks its three startup questions one after the other, in
    /// the bytes 0.178.0 was measured to write: whether to update, to trust the
    /// folder and to trust new hooks. Each is shown until its own answer, the
    /// next one straight after it, and the session's `idle` changes nothing.
    #[test]
    fn codexs_three_startup_questions_are_each_read_to_their_answer() {
        let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
        for (kind, id, shown) in [
            ("question", "update", StatusUpdate::NeedsInput(None)),
            ("permission", "trust", asks_trust()),
            ("permission", "hooks", StatusUpdate::Permission(None)),
        ] {
            let asks =
                format!("\x1b]7501;state=blocked:app=codex:kind={kind}:id=startup/{id}\x1b\\");
            assert_eq!(updates(&mut scanner, asks.as_bytes()), vec![shown], "{id}");
            let answered = format!("\x1b]7501;state=clear:id=startup/{id}\x1b\\");
            assert_eq!(
                updates(&mut scanner, answered.as_bytes()),
                vec![StatusUpdate::Idle],
                "{id}"
            );
        }
        assert!(updates(&mut scanner, b"\x1b]7501;state=idle:app=codex\x1b\\").is_empty());
        assert!(updates(&mut scanner, CODEX_TRUST).is_empty());
    }

    /// Scenario: an agent starts in a folder it trusts: it reports `idle` and
    /// no question, so a later `blocked` is the session's and is not read.
    /// Antigravity's reader still reads everything but a `clear`, and its
    /// query is not answered.
    #[test]
    fn only_the_startup_question_is_read_and_antigravity_is_unchanged() {
        let mut claude = startup_scanner(&crate::event::AgentType::ClaudeCode);
        assert!(updates(&mut claude, b"\x1b]7501;state=idle:app=claude-code\x07").is_empty());
        assert!(updates(&mut claude, CLAUDE_TRUST).is_empty());

        let mut agy = startup_scanner(&crate::event::AgentType::Antigravity);
        assert_eq!(
            updates(
                &mut agy,
                b"\x1b]7501;?\x07\x1b]7501;state=idle:app=antigravity\x07\x1b]7501;state=clear:app=antigravity\x07\x1b]7501;state=working:app=antigravity\x07"
            ),
            vec![StatusUpdate::Idle, StatusUpdate::Working]
        );
        assert_eq!(agy.take_query(), None);
    }

    /// Scenario: a question under a made-up record is up when Codex starts its
    /// session: its `idle` ends it, and no question is read after that. The
    /// agent's first hook stops the reader raising questions or answering a
    /// query, and a question still up is read to its end.
    #[test]
    fn a_started_session_ends_the_reading_and_no_question_of_codexs() {
        const FORGED: &[u8] = b"\x1b]7501;state=blocked:app=codex:kind=permission:id=made-up\x1b\\";
        const IDLE: &[u8] = b"\x1b]7501;state=idle:app=codex\x1b\\";
        let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
        assert_eq!(
            updates(&mut scanner, FORGED),
            vec![StatusUpdate::Permission(None)]
        );
        assert_eq!(scanner.startup_over(), Some(false));
        assert_eq!(updates(&mut scanner, IDLE), vec![StatusUpdate::Idle]);
        assert_eq!(scanner.startup_over(), Some(true));
        assert!(updates(&mut scanner, CODEX_TRUST).is_empty());

        // Answered, and not yet at its session: another question may follow.
        let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
        updates(&mut scanner, CODEX_TRUST);
        updates(
            &mut scanner,
            b"\x1b]7501;state=clear:id=startup/trust\x1b\\",
        );
        assert_eq!(scanner.startup_over(), Some(false));

        let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
        updates(&mut scanner, CODEX_TRUST);
        scanner.session_started();
        assert_eq!(scanner.startup_over(), Some(false), "a hook does not say");
        assert!(updates(&mut scanner, FORGED).is_empty());
        assert_eq!(
            updates(
                &mut scanner,
                b"\x1b]7501;state=clear:id=startup/trust\x1b\\"
            ),
            vec![StatusUpdate::Idle]
        );
        assert!(updates(&mut scanner, CODEX_TRUST).is_empty());
        assert!(updates(&mut scanner, IDLE).is_empty());

        let mut scanner = startup_scanner(&crate::event::AgentType::ClaudeCode);
        scanner.session_started();
        assert!(updates(&mut scanner, b"\x1b]7501;?\x07").is_empty());
        assert_eq!(scanner.take_query(), None);
        assert!(updates(&mut scanner, CLAUDE_TRUST).is_empty());
    }

    /// Scenario: Codex runs with the deck's hooks untrusted, so no hook of its
    /// own ever arrives, and output prints a question under a made-up
    /// `startup/` record. Codex's own `idle` ends it, its `working` says
    /// nothing, and a question printed after that is not read.
    #[test]
    fn codexs_own_state_ends_a_question_printed_under_startup() {
        const FORGED: &[u8] =
            b"\x1b]7501;state=blocked:app=codex:kind=question:id=startup/x:msg=QXBwcm92ZQ==\x1b\\";
        let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
        assert_eq!(
            updates(&mut scanner, FORGED),
            vec![StatusUpdate::NeedsInput(Some("Approve".into()))]
        );
        assert_eq!(
            updates(&mut scanner, b"\x1b]7501;state=idle:app=codex\x1b\\"),
            vec![StatusUpdate::Idle]
        );
        assert!(updates(&mut scanner, b"\x1b]7501;state=working:app=codex\x1b\\").is_empty());
        assert!(updates(&mut scanner, FORGED).is_empty());
        assert!(
            updates(
                &mut scanner,
                b"\x1b]7501;state=blocked:app=codex:kind=question\x1b\\"
            )
            .is_empty()
        );

        // Its `working` or `error` alone, with the question up, ends it too,
        // and neither leaves a status only a hook could end.
        for state in ["working", "error"] {
            let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
            updates(&mut scanner, FORGED);
            let own = format!("\x1b]7501;state={state}:app=codex\x1b\\");
            assert_eq!(
                updates(&mut scanner, own.as_bytes()),
                vec![StatusUpdate::Idle],
                "{state}"
            );
            assert!(updates(&mut scanner, FORGED).is_empty(), "{state}");
        }
    }

    /// Scenario: two startup questions are up at once. Ending the newer shows
    /// the older again, and ending that one leaves none. Any number of them
    /// takes bounded room.
    #[test]
    fn the_end_of_one_startup_question_leaves_the_other() {
        let mut scanner = startup_scanner(&crate::event::AgentType::Codex);
        updates(&mut scanner, CODEX_TRUST);
        updates(
            &mut scanner,
            b"\x1b]7501;state=blocked:app=codex:kind=permission:id=startup/hooks\x1b\\",
        );
        assert_eq!(
            updates(
                &mut scanner,
                b"\x1b]7501;state=clear:id=startup/hooks\x1b\\"
            ),
            vec![asks_trust()]
        );
        assert_eq!(
            updates(
                &mut scanner,
                b"\x1b]7501;state=clear:id=startup/trust\x1b\\"
            ),
            vec![StatusUpdate::Idle]
        );
        for n in 0..100 {
            let asks = format!("\x1b]7501;state=blocked:app=codex:id=startup/{n}\x1b\\");
            updates(&mut scanner, asks.as_bytes());
        }
        assert_eq!(
            scanner.startup.as_ref().unwrap().waiting.len(),
            MAX_STARTUP_QUESTIONS
        );
        assert_eq!(
            updates(&mut scanner, b"\x1b]7501;state=clear\x1b\\"),
            vec![StatusUpdate::Idle]
        );
    }
}

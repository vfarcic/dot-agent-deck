//! Where the user's words stop being a command and start being their words.
//!
//! PRD #802 D6, rebuilt. What shipped first was a **mode**: *"type to the
//! tester"* aimed the microphone and every later utterance was typed until an
//! exit phrase was heard. The mode is gone, and with it the two failures D6
//! itself warned about — a missed exit typed the exit phrase into the agent, a
//! false positive truncated somebody mid-sentence. What replaces it is one
//! utterance at a time: open the agent's pane, then say what you want typed.
//!
//! **PRD #1260 brought a mode back, on different terms.** *"type on"* enters
//! it for the pane on screen and *"type off"* leaves it, each only as the
//! WHOLE utterance ([`DICTATION_ON_PHRASES`], [`DICTATION_OFF_PHRASES`]), so a
//! false positive cannot truncate anybody mid-sentence; and the mode arms no
//! countdown, so a missed exit lands visibly and unsent in the prompt. While it
//! is on, nothing reaches the model: `outcome::dictation_intercept` classifies
//! each utterance against the reserved lists and types the rest whole.
//!
//! # The one property this module exists to hold
//!
//! **The app supplies the typed text; the model may only say where it starts.**
//! A dictation command with a free-text *content* parameter would mean the
//! model rewriting the user's words on their way into an agent's prompt, which
//! is unacceptable in the one place fidelity matters most. Locating a boundary
//! is a different job from supplying the content, and the difference is
//! verifiable: whatever the model returns as the introducing words is checked
//! against **our** transcript before a single character is typed, and the text
//! that goes to the agent is a slice of that transcript and never of the
//! model's answer. [`strip_opening`] is the whole of that check, and it fails
//! closed — a prefix that is not genuinely a prefix types nothing.
//!
//! # Two paths, one rule
//!
//! * the **fast path**: an utterance that opens with one of
//!   [`DICTATION_OPENERS`] is dictation, decided here, with no backend call at
//!   all.
//! * the **model fallback**: everything else goes to the resolver as usual, and
//!   an answer of `dictate_to_agent` carries the introducing words as its
//!   `prefix` param — which is then verified by the same [`strip_opening`] the
//!   fast path uses.
//!
//! **The fast path is an optimisation and NOT the vocabulary.** A closed list
//! of openers is the guess-the-magic-word problem this feature exists to
//! prevent: *"let's write a prompt …"*, *"tell it to …"*, *"ask it to …"* are
//! all things a user says and none of them is in the list. They work, because
//! the model finds the boundary for them. The list only decides who pays for a
//! round trip, and since the resolver runs on every utterance anyway to decide
//! whether it is a command, the fallback costs **no extra** call — it is the
//! call that was always going to happen.
//!
//! # The phrase lists here answer without a model, and that is a decision
//!
//! PRD #1733 replaced the word lists that held a MODEL'S pick to the user's
//! words (`heard_as`, `heard_as_whole`) with a meaning check, and its success
//! criterion says no phrase list answers or steers the model. The `*_PHRASES`
//! lists in this file are the documented exception (the 2026-10-20 decision on
//! issue #1733): the send phrases ([`SUBMIT_PHRASES`],
//! [`SUBMIT_WHERE_CALLABLE_PHRASES`]), the close over the New agent dialog
//! ([`CLOSE_OVER_DIALOG_PHRASES`]), and the dictation, typing-mode and
//! reading phrases. They are not a check on a model's pick: no model is asked
//! at all.
//!
//! **An observed name does not reach them.** Most are compared with the
//! WHOLE utterance — the transcript's words, an edge politeness word aside
//! (`outcome::whole_utterance`) — for equality with a fixed list written here.
//! Two are not: a [`DICTATION_OPENERS`] opener slices the user's own
//! transcript, and in the typing mode [`TRAILING_SEND_PHRASES`] is compared
//! with the utterance's separate FINAL sentence, so "What's the weather over
//! there? Send it." types the question and then sends it
//! (`outcome::trailing_send`, read by `outcome::dictation_intercept`, which
//! sets `then_submit`). None of them compares the utterance with a name from what
//! the model is shown — an agent's label, a deck, a directory: the screen and
//! whether the New agent dialog is open decide only where a list is answered.
//! A whole-utterance list does not fire on a sentence that merely contains one
//! of its phrases; the trailing-send rule fires on a final sentence that is
//! one, whatever was said before it.
//!
//! **They exist for latency** (issue #1246): a bare "send it" presses Enter
//! without the round trip, and routing it through the command model and then
//! the meaning check would add about a second to it. Moving them behind the
//! model would reverse that decision; `docs/develop/voice-first-design.md`
//! names them as the exception.

use std::ops::Range;

/// The openers an utterance may start with to be typed without asking anybody.
///
/// **Four verbs of producing text, and that is the whole test for membership.**
/// An utterance that begins *"type …"*, *"write …"*, *"say …"* or *"dictate
/// …"* is a request to put words somewhere; no row in `commands.toml` is about
/// producing text except the dictation one, so there is nothing for such an
/// utterance to be confused with. (`voice_dictation_no_opener_starts_another
/// _row_s_own_trigger_phrase` is the mechanical half of that claim: none of
/// these words opens a quoted trigger phrase in any other row's description.)
///
/// **What is deliberately NOT here matters more than what is.** *"submit"* was
/// named by the product owner as a plausible opener and is in
/// [`SUBMIT_PHRASES`] instead: *"submit"* on its own means press Enter, and a
/// word that means two different things is exactly the ambiguity the fast path
/// may not resolve by guessing. *"tell"*, *"ask"* and *"let's"* are absent for
/// the opposite reason — they are real openers, but where the content begins
/// after them varies (*"tell it to run the tests"* against *"tell the reviewer
/// that the build is green"*), and a fixed rule would cut in the wrong place.
/// The model cuts those, and the app checks the cut.
///
/// Matched as whole words against the normalised transcript, never as a
/// substring: *"typescript is confusing"* does not open with *"type"*, because
/// [`strip_opening`] compares token sequences and `typescript` is one token.
pub const DICTATION_OPENERS: [&str; 4] = ["type", "write", "say", "dictate"];

/// What presses Enter in the agent's prompt, said out loud.
///
/// **Matched against the WHOLE normalised transcript by equality, never as a
/// prefix and never as a suffix**, which is the entire defence against the
/// false positive that makes this dangerous. A trailing rule would submit
/// *"the meeting is at the"* when the user said *"type the meeting is at the
/// end"*, and no candidate phrase escapes that — *"tell him to send it"*
/// defeats *"send it"* identically. Submitting is the last thing that happens
/// to a prompt, so a half-finished instruction delivered to an agent is
/// unrecoverable. Whole-utterance equality means only an utterance that IS one
/// of these phrases submits anything. The one allowance is an edge politeness
/// word — *"okay, send it please"* — stripped exactly as
/// `outcome::whole_utterance` strips it, and never a word that carries content.
///
/// The cost is stated rather than hidden: these six phrases are the words a
/// user cannot dictate *alone*. *"type end"* types `end`; a bare *"end"*
/// submits. That is the trade, and it is the one the product owner asked for.
///
/// **"stop" is deliberately absent**, though it was suggested. A bare *"stop"*
/// is the most likely thing somebody says when they want everything to stop,
/// and `voice_off`'s own description claims *"stop listening"*, *"stop voice"*
/// and *"stop voice control"*. Making a bare *"stop"* press Enter in an agent's
/// prompt would put the irreversible action on the word most likely to be said
/// in a panic.
///
/// **"go ahead" is absent from this list and is still a send phrase**, which is
/// worth saying because the two halves read like a contradiction. This list is
/// answered on EVERY screen — refused with the row's hint off the agent screen
/// — and a bare *"go ahead"* is `start_new_agent`'s over the New agent dialog,
/// which that refusal would take from it. So the other send phrases
/// ([`SUBMIT_WHERE_CALLABLE_PHRASES`]), *"go ahead"* among them, are answered
/// locally only where the row is callable, and reach the model everywhere else
/// (`outcome::local_intercept`, issue #1246). This list decides who answers an
/// utterance, never what happens to it, which is why linkage-check rule 14 runs
/// one way only. The worry that kept it out — an
/// agent that has just asked *"shall I proceed?"* makes *"go ahead"* an answer
/// the user wants **typed** — is real, and keeping it out does not serve it:
/// [`strip_opening`] always strips at least one introducing token, so no
/// utterance is ever typed whole. *"type go ahead"* is how those words get
/// typed.
pub const SUBMIT_PHRASES: [&str; 6] = ["end", "send", "send it", "submit", "enter", "press enter"];

/// The rest of the send phrases answered without a model, said as the whole
/// utterance — but, unlike [`SUBMIT_PHRASES`], only where `submit_prompt` can
/// run (an agent's pane, `outcome::local_intercept`) and in typing mode
/// (`outcome::dictation_intercept`). Elsewhere they reach the model, which
/// answers a bare *"go ahead"* over the New agent dialog with
/// `start_new_agent` (issue #1246).
///
/// They were `submit_prompt`'s `heard_as_whole` entries in `commands.toml`
/// until PRD #1733 replaced that column with the meaning check; the fast path
/// answered from that column, so the list moved here rather than going. It
/// answers without the model or the meaning check, the module docs' documented
/// exception, for #1246's latency. Whole-utterance for [`SUBMIT_PHRASES`]'
/// reason.
pub const SUBMIT_WHERE_CALLABLE_PHRASES: [&str; 5] = [
    "submit it",
    "go ahead",
    "that is the end",
    "finished",
    "the prompt is finished",
];

/// A plain request to close what is on top, said as the whole utterance and
/// answered without a model while the New agent dialog is open
/// (`outcome::local_intercept`, #1260): asked of the model, *"Close new
/// agent"* — the dialog's X button — came back as `discard_new_agent` about
/// one time in fifteen.
///
/// `close`'s `heard_as_whole_while` list in `commands.toml` until PRD #1733,
/// which made that row's dialog rule a whole-sentence meaning check
/// (`whole_while`); the fast path answered from the list, so it moved here,
/// and still answers without the model or the meaning check (the module docs'
/// documented exception).
/// It leaves out the words a user filling a form says for other reasons —
/// `done`, `leave`, `back` — which then go to the model and its check.
pub const CLOSE_OVER_DIALOG_PHRASES: [&str; 15] = [
    "close",
    "close this",
    "close it",
    "close the dialog",
    "close this dialog",
    "close the new agent dialog",
    "close new agent",
    "cancel",
    "cancel this",
    "cancel it",
    "never mind",
    "dismiss",
    "dismiss this",
    "hide this",
    "get rid of this",
];

/// What sends the prompt when said as a SEPARATE FINAL SENTENCE of an
/// utterance in the dictation mode (PR #1451 round 3): *"What's the weather
/// over there? Send it."* types the question and then presses Enter.
///
/// **Narrower than [`SUBMIT_PHRASES`] on purpose.** A sentence of its own is
/// still a trailing rule, so it carries the false positive that list's doc
/// describes; these four are the words that say *send* and nothing else.
/// *"end"*, *"enter"*, *"finished"* and *"go ahead"* are ordinary closing words
/// of a dictated sentence (*"…and stop at the end."*, *"Go ahead."* answering
/// an agent's question), so they keep sending only as the whole utterance. A
/// send phrase inside a sentence is never one: *"tell him to send it"* is
/// typed.
pub const TRAILING_SEND_PHRASES: [&str; 4] = ["send", "send it", "submit", "press enter"];

/// What enters the dictation mode (PRD #1260), said as the whole utterance.
///
/// **Whole-utterance equality only**, for the reason [`SUBMIT_PHRASES`] is:
/// entering changes how every later utterance is treated, so it must never
/// ground on words said in passing — *"type on the tester's prompt that the
/// build is on"* is dictation, not a mode switch, and so is *"I was talking on
/// the phone"*. Answered locally ahead of [`DICTATION_OPENERS`], because *"type
/// on"* and *"dictate on"* open with the openers `type` and `dictate` and would
/// otherwise type the word `on`. The cost is stated rather than hidden: a bare
/// *"type on"* can no longer dictate the single word `on`; *"type the word on"*
/// still can.
///
/// Every entry has its counterpart in [`DICTATION_OFF_PHRASES`] (#1544): a
/// phrasing that enters the mode but has no matching exit would be typed into
/// the prompt when the user says it to leave.
pub const DICTATION_ON_PHRASES: [&str; 13] = [
    "type on",
    "typing on",
    "start typing",
    "dictation on",
    "start dictation",
    "keep typing",
    "talking on",
    "start talking",
    "speaking on",
    "start speaking",
    "dictate on",
    "writing on",
    "start writing",
];

/// What leaves the dictation mode, said as the whole utterance.
///
/// Live in the mode, and answered locally in `Idle` too — where it reports
/// there was nothing to stop rather than typing the word `off`. An exit is only
/// ever a whole utterance, which is what keeps a false positive from
/// truncating somebody mid-sentence: *"we should stop typing the logs"* is
/// typed.
///
/// *"stop talking"* is here rather than in [`VOICE_OFF_PHRASES`], though it
/// could be meant as voice off: it is the counterpart of *"start talking"*, and
/// heard as an exit it costs nothing a user cannot see — the mode ends, the
/// microphone stays open, and *"voice off"* still turns it off.
pub const DICTATION_OFF_PHRASES: [&str; 13] = [
    "type off",
    "typing off",
    "stop typing",
    "dictation off",
    "stop dictation",
    "done typing",
    "talking off",
    "stop talking",
    "speaking off",
    "stop speaking",
    "dictate off",
    "writing off",
    "stop writing",
];

/// What turns voice off while the dictation mode is on, said as the whole
/// utterance.
///
/// Outside the mode `voice_off` is the model's to answer, from its row's
/// description; inside it nothing reaches the model, so the phrases that stay
/// live have to be a list. The biggest stop is checked first — a future
/// overlap with another list must not leave a live microphone after a user
/// asked for it to stop.
pub const VOICE_OFF_PHRASES: [&str; 8] = [
    "voice off",
    "turn off the voice",
    "turn voice off",
    "stop listening",
    "stop voice control",
    "stop voice",
    "mute",
    "mic off",
];

/// What interrupts the open agent's turn while the dictation mode is on (PRD
/// #1541), said as the whole utterance — and, outside the mode on the agent
/// screen, what is answered with "say typing on first" instead of running.
///
/// **Typing mode decides what a word means** (PRD #1541 M1 decision 2): with
/// the mode on the user is talking to the agent about its prompt, so these are
/// commands there and nowhere else. Whole-utterance equality, for
/// [`SUBMIT_PHRASES`]' reason: *"interrupt the build if a test fails"* is
/// typed. The cost is the usual one — none of these can be dictated alone.
pub const INTERRUPT_PHRASES: [&str; 3] = ["interrupt", "interrupt it", "interrupt that"];

/// The bare *"stop"* forms, which interrupt the agent's turn **only while the
/// dictation mode is on** (PRD #1541 M1 decision 4).
///
/// A list of their own rather than part of [`INTERRUPT_PHRASES`], because the
/// two halves differ outside the mode: there a bare *"stop"* is NOT answered
/// as an interrupt — on the agent screen it opens the agent-close confirmation
/// (issue #1402), after reading's silence controls have had their turn —
/// while *"interrupt"* is answered with "say typing on first". *"stop typing"*
/// and *"stop listening"* are different whole phrases and keep their meanings.
pub const TYPING_STOP_PHRASES: [&str; 3] = ["stop", "stop it", "stop that"];

/// What starts reading mode for the open agent (PRD #1497), said as the whole
/// utterance.
///
/// Whole-utterance equality for [`DICTATION_ON_PHRASES`]' reason: entering a
/// mode must never ground on words said in passing — *"start reading the
/// logs"* is not this. Answered locally in every mode, ahead of the dictation
/// mode's own classification, so *"reading on"* said while typing starts
/// reading rather than being typed.
pub const READING_ON_PHRASES: [&str; 4] = [
    "reading on",
    "start reading",
    "reading mode on",
    "read to me",
];

/// What ends reading mode, said as the whole utterance (PRD #1497). Answered
/// locally in every mode, like [`READING_ON_PHRASES`].
pub const READING_OFF_PHRASES: [&str; 4] = [
    "reading off",
    "stop reading",
    "reading mode off",
    "done reading",
];

/// What silences the app's own speech (PRD #1497 D6, D8), said as the whole
/// utterance. It cuts off what is being said and drops what is waiting, and
/// leaves reading on.
///
/// Answered locally on every screen and in every mode while reading is on or
/// the app is speaking — the one list D8 lets through while the app is
/// speaking, together with the bare *"stop"* forms ([`TYPING_STOP_PHRASES`]),
/// which mean this only while speech is playing or reading is on outside
/// typing mode (see `outcome::reading_intercept`). With reading off and
/// nothing being said they are not reserved, so typing mode types them.
pub const QUIET_PHRASES: [&str; 5] = ["quiet", "be quiet", "silence", "hush", "shush"];

/// What empties the open agent's prompt while the dictation mode is on (PRD
/// #1541), said as the whole utterance. Outside the mode on the agent screen
/// these are answered with "say typing on first". *"clear the cache please and
/// then run it"* is typed.
pub const CLEAR_PROMPT_PHRASES: [&str; 6] = [
    "clear the prompt",
    "clear prompt",
    "clear it",
    "clear all",
    "clear everything",
    "delete everything",
];

/// What removes the last thing voice typed into the open agent's prompt while
/// the dictation mode is on (PRD #1541), said as the whole utterance. Outside
/// the mode on the agent screen these are answered with "say typing on first".
/// *"we should work on the scratch feature"* is typed.
pub const SCRATCH_PHRASES: [&str; 7] = [
    "scratch that",
    "scratch it",
    "scratch the last part",
    "scratch the last sentence",
    "scratch the last prompt",
    "delete that",
    "undo that",
];

/// One transcript, reduced to the form the phrase lists are compared against.
///
/// Case, punctuation and spacing are all things a transcriber decides for
/// itself — *"Send it."*, *"send it"* and *"Send, it"* are the same two words —
/// so comparing raw text would make every phrase here a lottery on the
/// backend's punctuation model. Everything that is not a letter or a digit is a
/// separator, and what comes back is the tokens lowercased and joined by one
/// space.
pub fn normalise(text: &str) -> String {
    tokens(text)
        .into_iter()
        .map(|token| token.word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the whole utterance IS one of `phrases`.
///
/// Equality against the normalised form, which is what makes this safe to call
/// on text the user meant to have typed. See [`SUBMIT_PHRASES`] for why it is
/// never a prefix or suffix test.
pub fn whole_utterance_is(text: &str, phrases: &[&str]) -> bool {
    let phrase = normalise(text);
    phrases.contains(&phrase.as_str())
}

/// The opener this utterance begins with, if it begins with one.
///
/// Longest match first, so a multi-word opener is not shadowed by a one-word
/// one that happens to start it. There are no multi-word openers today; the
/// ordering is here so adding one is a list edit rather than a bug.
pub fn opening_with<'a>(text: &str, openers: &'a [&'a str]) -> Option<&'a str> {
    openers
        .iter()
        .copied()
        .filter(|opener| strip_opening(text, opener).is_some())
        .max_by_key(|opener| tokens(opener).len())
}

/// Everything after `opening`, verbatim — or `None` if `opening` is not
/// genuinely how this transcript starts.
///
/// **This is the fidelity guarantee, and it is a function rather than a
/// comment.** The model may mark a boundary; it may not supply text. So the
/// words it marked are compared, token for token, against the front of *our*
/// transcript, and what is returned is a slice of **that** transcript. A model
/// that answers with a prefix nobody said gets `None`, and `None` types
/// nothing — there is deliberately no path that falls back to the model's own
/// string.
///
/// # Token-wise, not byte-wise
///
/// The comparison is over normalised tokens because the model is answering from
/// a transcript it was shown as prose and will differ from it in case and
/// punctuation — *"Let's write a prompt"* against *"let's write a prompt,"* is
/// the same boundary. Comparing tokens also makes a partial-word match
/// impossible: *"type"* does not open *"typescript is confusing"*, because
/// `typescript` is one token and `type` is another.
///
/// # What comes back is the raw remainder
///
/// The returned slice is the transcript itself from the end of the last matched
/// token, with the whitespace after it removed and — at most once — a single
/// separating `:`, `,` or dash removed after that. A transcriber writes *"Type:
/// run the login tests"* as readily as *"Type run the login tests"*, and typing
/// a leading colon into an agent's prompt is a transcription artefact rather
/// than the user's word. Nothing else is touched: quotes, inner punctuation,
/// casing and spacing are the user's and survive to the agent byte for byte.
pub fn strip_opening<'a>(text: &'a str, opening: &str) -> Option<&'a str> {
    let opening = tokens(opening);
    if opening.is_empty() {
        return None;
    }
    let spoken = tokens(text);
    if spoken.len() < opening.len() {
        return None;
    }
    if !spoken
        .iter()
        .zip(opening.iter())
        .all(|(said, marked)| said.word == marked.word)
    {
        return None;
    }
    let end = spoken[opening.len() - 1].at.end;
    let rest = text[end..].trim_start();
    let rest = rest
        .strip_prefix(|character: char| {
            matches!(character, ':' | ',' | '-' | '\u{2013}' | '\u{2014}')
        })
        .unwrap_or(rest);
    Some(rest.trim_start())
}

/// The characters that end a clause, for [`introduction_ends_a_clause`] and
/// [`holds_more_than_one_clause`].
const CLAUSE_ENDS: [char; 5] = [';', '.', '!', '?', '\u{2026}'];

/// What may close the clause a clause-ending character ends, between it and
/// the space: quotation marks and closing brackets ("switch to \u{201c}typing.\u{201d}
/// The meeting begins at noon").
const CLAUSE_CLOSERS: [char; 8] = ['"', '\'', '\u{201d}', '\u{2019}', ')', ']', '}', '\u{00bb}'];

/// Whether `after`, the text right after a clause-ending character, starts a
/// new clause: any closing quotation marks or brackets, then whitespace, then
/// a word — a run of non-whitespace holding a letter or a digit, so one that
/// opens with a quotation mark, a bracket or a point counts ("\"the", ".NET",
/// "#12"). A point inside a word or a number ("v1.2", "e.g.config") or one
/// that opens the first word (".NET" right after an introduction) has no
/// whitespace after it, so it ends nothing here.
fn starts_a_clause(after: &str) -> bool {
    let closed = after.trim_start_matches(CLAUSE_CLOSERS);
    let rest = closed.trim_start();
    rest.len() < closed.len()
        && rest
            .split(char::is_whitespace)
            .next()
            .is_some_and(|word| word.chars().any(char::is_alphanumeric))
}

/// Whether the words marked as a dictation's introduction end a clause in
/// `text`: the transcript, right after the last marked word, carries `;`, `.`,
/// `!`, `?` or `…` and then a new clause ([`starts_a_clause`], issue #2787).
///
/// An introduction leads UP TO what is to be written — "tell it to", "let's
/// write a prompt", "write this down:" — so the words after it are its object,
/// joined to it by nothing, a colon, a comma or a dash ([`strip_opening`]
/// drops one of those). Words followed by a clause's end are a complete
/// sentence of their own, and what follows them is something else the user
/// said, not what they asked to have written: "capture my speech as text from
/// now on; the meeting begins at noon" is a request for typing mode and a
/// remark, and `gpt-6-luna` marked its first clause as the introduction in 11
/// of 30 runs, each of which typed "; the meeting begins at noon" into the
/// agent. This holds whatever any model answers, because it reads only the
/// transcript. A mark of the whole utterance leaves at most its closing
/// punctuation, which is the case the row's own fallback reads ("tell it to
/// run the tests." marked whole still types "run the tests."), and text that
/// opens with a point ("tell it to .NET is the target") does not end a clause.
/// A mark that is not the front of the transcript is `false` here and refused
/// by [`strip_opening`]'s own `None`.
pub fn introduction_ends_a_clause(text: &str, introduction: &str) -> bool {
    strip_opening(text, introduction).is_some_and(|rest| {
        // Joined to its text by the colon, comma or dash `strip_opening`
        // dropped, the introduction leads up to what follows, whatever that
        // opens with ("tell it to: … continued").
        let joined = text[..text.len() - rest.len()]
            .trim_end()
            .ends_with([':', ',', '-', '\u{2013}', '\u{2014}']);
        !joined && rest.strip_prefix(CLAUSE_ENDS).is_some_and(starts_a_clause)
    })
}

/// Whether `text` holds more than one clause: `;`, `.`, `!`, `?` or `…`
/// followed by a new clause ([`starts_a_clause`]) anywhere in it (issue
/// #2787). Read over the whole utterance a dictation came from, so a second
/// clause counts wherever the model's mark put it: in the text to type
/// ("from now on; the meeting begins at noon", marked after "as text") or in
/// the introduction ("…from now on; the meeting begins", leaving "at noon").
/// A closing full stop, a point inside a word or a number ("v1.2", ".NET")
/// and an abbreviation glued to the next word do not make a second clause; an
/// abbreviation followed by a space ("e.g. by Friday") does, which costs only
/// the wait for a second vote.
pub fn holds_more_than_one_clause(text: &str) -> bool {
    text.char_indices().any(|(at, character)| {
        CLAUSE_ENDS.contains(&character) && starts_a_clause(&text[at + character.len_utf8()..])
    })
}

/// One word of a transcript: where it is, and what it normalises to.
struct Token {
    at: Range<usize>,
    word: String,
}

/// Every maximal run of letters and digits, in order.
///
/// The same character class [`normalise`] describes, computed once so the
/// normalised form and the byte offsets can never disagree about where a word
/// ended — which is the only reason [`strip_opening`] can return a slice of the
/// original text after matching against a normalised one.
fn tokens(text: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut start: Option<usize> = None;
    for (at, character) in text.char_indices() {
        if character.is_alphanumeric() {
            start.get_or_insert(at);
        } else if let Some(from) = start.take() {
            found.push(Token {
                at: from..at,
                word: text[from..at].to_lowercase(),
            });
        }
    }
    if let Some(from) = start {
        found.push(Token {
            at: from..text.len(),
            word: text[from..].to_lowercase(),
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::table::table;

    #[test]
    fn voice_dictation_normalise_folds_case_punctuation_and_spacing() {
        assert_eq!(normalise("  Send,  IT.  "), "send it");
        assert_eq!(normalise("Let's write a prompt"), "let s write a prompt");
        assert_eq!(normalise(""), "");
        assert_eq!(normalise("!!!"), "");
    }

    #[test]
    fn voice_dictation_a_submit_phrase_is_matched_whole_and_never_as_a_part() {
        assert!(whole_utterance_is("End.", &SUBMIT_PHRASES));
        assert!(whole_utterance_is("send it", &SUBMIT_PHRASES));
        // The false positive the whole-utterance rule exists to make
        // impossible. Both of these were typed by a user who meant every word.
        assert!(!whole_utterance_is(
            "the meeting is at the end",
            &SUBMIT_PHRASES
        ));
        assert!(!whole_utterance_is("tell him to send it", &SUBMIT_PHRASES));
        assert!(!whole_utterance_is("end of file", &SUBMIT_PHRASES));
    }

    #[test]
    fn voice_dictation_an_opener_is_a_whole_word() {
        assert_eq!(
            opening_with("type run the tests", &DICTATION_OPENERS),
            Some("type")
        );
        // `typescript` is one token, so nothing opens with `type` here.
        assert_eq!(
            opening_with("typescript is confusing", &DICTATION_OPENERS),
            None
        );
        assert_eq!(opening_with("open the tester", &DICTATION_OPENERS), None);
    }

    #[test]
    fn voice_dictation_the_remainder_is_the_transcript_byte_for_byte() {
        // The whole point: what reaches the agent is a slice of what was heard.
        let heard = "type Run the login tests, then report \"DONE\"";
        let rest = strip_opening(heard, "type").expect("a genuine prefix");
        assert_eq!(rest, "Run the login tests, then report \"DONE\"");
        assert_eq!(rest, &heard[heard.len() - rest.len()..]);
    }

    /// Scenario: issue #2787. Marked words followed by a clause's end and a
    /// new clause, quoted or not, are a sentence of their own, whether or not
    /// the model's mark carries the punctuation; an introduction joined to its
    /// words by nothing, a colon, a comma or a dash leads up to them, and so
    /// does one followed by a word that opens with a point (".NET"); a mark
    /// that is not the front of the transcript is not judged here.
    #[test]
    fn voice_dictation_an_introduction_that_ends_a_clause_is_found() {
        let mixed = "capture my speech as text from now on; the meeting begins at noon";
        assert!(introduction_ends_a_clause(
            mixed,
            "capture my speech as text from now on"
        ));
        assert!(introduction_ends_a_clause(
            mixed,
            "capture my speech as text from now on;"
        ));
        for ending in [".", "!", "?", "\u{2026}"] {
            let said = format!("start typing{ending} the meeting begins at noon");
            assert!(introduction_ends_a_clause(&said, "start typing"), "{said}");
        }
        // A quoted or bracketed second clause still starts one.
        for said in [
            "start typing; \"the meeting begins at noon\"",
            "start typing. \u{201c}The meeting begins at noon\u{201d}",
            "start typing; (the meeting begins at noon)",
            "start typing; .NET is the target",
        ] {
            assert!(introduction_ends_a_clause(said, "start typing"), "{said}");
        }
        // A point that opens the first word to type ends no clause, and an
        // introduction joined to its text by a colon leads up to it whatever
        // the text opens with.
        for said in [
            "tell it to .NET is the target",
            "tell it to .gitignore the logs",
            "tell it to: \u{2026} continued",
            "tell it to: ... continued",
        ] {
            assert!(!introduction_ends_a_clause(said, "tell it to"), "{said}");
        }
        for said in [
            "tell it to run the tests",
            "write this down: the build is green",
            "tell it, the build is green",
            "let's write a prompt - run the login tests",
            "tell it to run the tests; then lint",
        ] {
            let introduction = if said.starts_with("tell it to") {
                "tell it to"
            } else if said.starts_with("tell it") {
                "tell it"
            } else if said.starts_with("write") {
                "write this down"
            } else {
                "let's write a prompt"
            };
            assert!(!introduction_ends_a_clause(said, introduction), "{said}");
        }
        // The mark is not the front of the transcript, and a mark of the whole
        // utterance leaves only its closing punctuation: neither is this
        // guard's to refuse.
        assert!(!introduction_ends_a_clause(mixed, "the meeting"));
        assert!(!introduction_ends_a_clause(
            "tell it to run the tests.",
            "tell it to run the tests"
        ));
    }

    /// Scenario: issue #2787. Text with a clause's end followed by more words,
    /// quoted or bracketed or not, holds more than one clause; a point inside
    /// a version, a word or an abbreviation, a leading point and a closing
    /// full stop do not make a second one.
    #[test]
    fn voice_dictation_text_with_a_second_clause_is_found() {
        for text in [
            "from now on; the meeting begins at noon",
            "run the tests. Then lint",
            "is it green? Tell me",
            "wait\u{2026} run it again",
            "from now on; \"the meeting begins at noon\"",
            "from now on; \u{2018}the meeting begins at noon\u{2019}",
            "from now on. (The meeting begins at noon.)",
            "from now on; .NET is the target",
            "switch to \u{201c}typing.\u{201d} The meeting begins at noon",
            "switch to \"typing.\" The meeting begins at noon",
            "start typing (now). The meeting begins at noon",
            "capture my speech as text from now on; the meeting begins at noon",
        ] {
            assert!(holds_more_than_one_clause(text), "{text}");
        }
        for text in [
            "run the tests",
            "run the tests.",
            "bump it to v1.2 and tag it",
            "fix the e.g.config parsing",
            "make .NET the target",
            "run the tests;",
            "run the tests; \"",
        ] {
            assert!(!holds_more_than_one_clause(text), "{text}");
        }
    }

    #[test]
    fn voice_dictation_an_unusual_opener_is_stripped_by_the_marked_boundary() {
        let heard = "let's write a prompt run the tests";
        assert_eq!(
            strip_opening(heard, "let's write a prompt"),
            Some("run the tests")
        );
        // The model's own casing and punctuation differ from the transcript's
        // and must not matter — it is marking a boundary, not quoting.
        assert_eq!(
            strip_opening(heard, "Let us"),
            None,
            "different words are a different boundary"
        );
        assert_eq!(
            strip_opening(
                "Let's write a prompt: run the tests",
                "let's write a prompt"
            ),
            Some("run the tests"),
            "a transcriber's separating colon is not the user's word"
        );
    }

    #[test]
    fn voice_dictation_a_prefix_nobody_said_is_refused_rather_than_trusted() {
        // The fidelity guarantee, pinned. A model that answers with words the
        // user did not say gets nothing, and there is no path that types its
        // string instead of ours.
        assert_eq!(strip_opening("run the login tests", "please type"), None);
        assert_eq!(strip_opening("type the tests", "write"), None);
        assert_eq!(
            strip_opening("type", "type the tests"),
            None,
            "a prefix longer than the transcript is not a prefix"
        );
        assert_eq!(strip_opening("type the tests", ""), None);
        assert_eq!(
            strip_opening("run the tests", "run the tests"),
            Some(""),
            "a prefix that swallows the utterance leaves nothing to type"
        );
    }

    #[test]
    fn voice_dictation_the_two_phrase_lists_are_disjoint() {
        // The precedence between them is load-bearing — submit is checked
        // first — and the panel's own comment says the order decides nothing
        // BECAUSE they share no phrase. A shared phrase would make that
        // silently untrue.
        for opener in DICTATION_OPENERS {
            assert!(
                !SUBMIT_PHRASES.contains(&opener),
                "`{opener}` opens a dictation and submits one"
            );
        }
    }

    /// Scenario: switching dictation on or off requires the entire utterance.
    /// A phrase embedded in words to type must remain ordinary dictation.
    #[test]
    fn voice_dictation_mode_switches_match_only_whole_utterances() {
        for phrase in [
            "type on",
            "typing on",
            "start typing",
            "dictation on",
            "start dictation",
            "keep typing",
            "talking on",
            "start talking",
            "speaking on",
            "start speaking",
            "dictate on",
            "writing on",
            "start writing",
        ] {
            assert!(
                whole_utterance_is(phrase, &DICTATION_ON_PHRASES),
                "{phrase}"
            );
            assert!(
                !whole_utterance_is(&format!("{phrase} the tests"), &DICTATION_ON_PHRASES),
                "{phrase}"
            );
        }
        for phrase in [
            "type off",
            "typing off",
            "stop typing",
            "dictation off",
            "stop dictation",
            "done typing",
            "talking off",
            "stop talking",
            "speaking off",
            "stop speaking",
            "dictate off",
            "writing off",
            "stop writing",
        ] {
            assert!(
                whole_utterance_is(phrase, &DICTATION_OFF_PHRASES),
                "{phrase}"
            );
            assert!(
                !whole_utterance_is(
                    &format!("we should {phrase} the logs"),
                    &DICTATION_OFF_PHRASES
                ),
                "{phrase}"
            );
        }
        assert!(!whole_utterance_is(
            "type on the tester's prompt that the build is on",
            &DICTATION_ON_PHRASES
        ));
        assert!(!whole_utterance_is(
            "we should stop typing the logs to the file",
            &DICTATION_OFF_PHRASES
        ));
        // #1544's control, in both directions.
        for phrases in [&DICTATION_ON_PHRASES[..], &DICTATION_OFF_PHRASES[..]] {
            assert!(!whole_utterance_is("I was talking on the phone", phrases));
            assert!(!whole_utterance_is(
                "she was speaking off the record",
                phrases
            ));
        }
    }

    /// Scenario: every phrasing that starts typing mode has a matching phrasing
    /// that stops it, so a user who enters by one word can leave by the same
    /// word instead of having it typed into the prompt.
    #[test]
    fn voice_dictation_every_on_phrase_has_its_off_counterpart() {
        for on in DICTATION_ON_PHRASES {
            let off = match on.split_once(' ') {
                Some((verb, "on")) => format!("{verb} off"),
                Some(("start", rest)) => format!("stop {rest}"),
                Some(("keep", "typing")) => "done typing".to_string(),
                _ => panic!("{on:?} has no counterpart rule"),
            };
            assert!(
                DICTATION_OFF_PHRASES.contains(&off.as_str()),
                "{on:?} enters typing mode but {off:?} does not leave it"
            );
        }
        assert_eq!(DICTATION_ON_PHRASES.len(), DICTATION_OFF_PHRASES.len());
    }

    /// Scenario: each prompt-control phrase (interrupt, clear, scratch) is
    /// matched only as the whole utterance; a sentence that merely contains
    /// one of the words, or opens with a dictation opener, is not a match.
    #[test]
    fn voice_dictation_prompt_control_phrases_match_only_whole_utterances() {
        let lists: [(&[&str], &[&str]); 4] = [
            (
                &INTERRUPT_PHRASES,
                &["interrupt", "interrupt it", "interrupt that"],
            ),
            (&TYPING_STOP_PHRASES, &["stop", "stop it", "stop that"]),
            (
                &CLEAR_PROMPT_PHRASES,
                &[
                    "clear the prompt",
                    "clear prompt",
                    "clear it",
                    "clear all",
                    "clear everything",
                    "delete everything",
                ],
            ),
            (
                &SCRATCH_PHRASES,
                &[
                    "scratch that",
                    "scratch it",
                    "scratch the last part",
                    "scratch the last sentence",
                    "scratch the last prompt",
                    "delete that",
                    "undo that",
                ],
            ),
        ];
        for (list, expected) in lists {
            assert_eq!(list, expected);
            for phrase in list {
                assert!(whole_utterance_is(phrase, list), "{phrase}");
                assert!(
                    whole_utterance_is(&format!("{}.", phrase.to_uppercase()), list),
                    "{phrase}"
                );
                for opener in DICTATION_OPENERS {
                    assert!(
                        !whole_utterance_is(&format!("{opener} {phrase}"), list),
                        "{opener} {phrase}"
                    );
                }
            }
        }
        for (said, list) in [
            (
                "we should work on the scratch feature",
                &SCRATCH_PHRASES[..],
            ),
            ("scratch that idea and start over", &SCRATCH_PHRASES[..]),
            ("stop the build when tests fail", &TYPING_STOP_PHRASES[..]),
            (
                "interrupt the build if a test fails",
                &INTERRUPT_PHRASES[..],
            ),
            (
                "clear the cache please and then run it",
                &CLEAR_PROMPT_PHRASES[..],
            ),
        ] {
            assert!(!whole_utterance_is(said, list), "{said}");
        }
    }

    /// Scenario: all locally reserved mode and submit words have one meaning.
    /// A newly shared phrase would make classification order determine an action.
    #[test]
    fn voice_dictation_reserved_phrase_lists_are_pairwise_disjoint() {
        let lists: [(&str, &[&str]); 12] = [
            ("dictation on", &DICTATION_ON_PHRASES),
            ("dictation off", &DICTATION_OFF_PHRASES),
            ("submit", &SUBMIT_PHRASES),
            ("voice off", &VOICE_OFF_PHRASES),
            ("interrupt", &INTERRUPT_PHRASES),
            ("typing stop", &TYPING_STOP_PHRASES),
            ("clear prompt", &CLEAR_PROMPT_PHRASES),
            ("scratch", &SCRATCH_PHRASES),
            ("opener", &DICTATION_OPENERS),
            ("reading on", &READING_ON_PHRASES),
            ("reading off", &READING_OFF_PHRASES),
            ("quiet", &QUIET_PHRASES),
        ];
        for (left_index, (left_name, left)) in lists.iter().enumerate() {
            for (right_name, right) in lists.iter().skip(left_index + 1) {
                for phrase in *left {
                    assert!(
                        !right.contains(phrase),
                        "{phrase:?} is both {left_name} and {right_name}"
                    );
                }
            }
        }
    }

    #[test]
    fn voice_dictation_no_opener_starts_another_row_s_own_trigger_phrase() {
        // The mechanical half of "unambiguous": a row's description offers its
        // triggers as quoted phrases, and none of those phrases begins with an
        // opener. A row that started claiming `"type ..."` would make the fast
        // path steal utterances the model should have judged.
        for row in table().rows() {
            if matches!(
                row.id.as_str(),
                "dictate_to_agent" | "dictation_on" | "dictation_off"
            ) {
                continue;
            }
            for quoted in row.description.split('"').skip(1).step_by(2) {
                let claimed = normalise(quoted);
                for opener in DICTATION_OPENERS {
                    assert!(
                        opening_with(&claimed, &[opener]).is_none(),
                        "`{}` claims the phrase {quoted:?}, which the fast path would swallow",
                        row.id
                    );
                }
            }
        }
    }
}

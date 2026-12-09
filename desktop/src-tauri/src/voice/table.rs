//! The command table: what it is, how it is parsed, and every way a row can be
//! refused.
//!
//! The file itself is `commands.toml` beside this one, embedded with
//! `include_str!` so it ships inside the binary and cannot drift from the build
//! that compiled it.

use std::fmt;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::{VoiceDirectories, VoiceNewAgent};

/// The table's source, compiled in.
pub const TABLE_SOURCE: &str = include_str!("commands.toml");

/// The action the model answers with when nothing in the table fits.
///
/// **This is most of the safety, not a polish item.** A closed enum with no
/// escape forces a pick, which turns "what time is it?" into a real action;
/// with the escape present the model answered `{"action":"none"}` for exactly
/// that utterance in the PRD's measurement. It is reserved: a row claiming this
/// id is refused by [`TableError::ReservedId`].
pub const NO_MATCH_ACTION: &str = "none";

/// Which top-level surface is in front — the three `DeckView` kinds in
/// `desktop/src/types.ts`, the in-app pull request browser (PRD #1401), and
/// the closed set the `screens` column draws from.
///
/// It cannot express *"an overlay is open"* in general: five of the rail's
/// seven buttons toggle booleans that are not in `DeckView` at all, so a
/// command whose availability depends on one of those is a change to where
/// that state lives and not a change to this enum.
///
/// [`Screen::PullRequest`] is the one surface here that is not a `DeckView`,
/// and it earns the place by being a screen in every way voice cares about: it
/// covers the view under it — the agent's pane and its prompt included — and
/// has commands of its own (`open_pr_in_browser`, the scrolls of its page).
/// The webview declares it INSTEAD of the view under it while the browser is
/// open, so a row callable on `agent` is not callable over the browser, which
/// is what keeps dictation out of a prompt the user cannot see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    Deck,
    Overview,
    Agent,
    /// The in-app pull request browser, open over one of the three above.
    PullRequest,
}

impl Screen {
    pub const ALL: [Screen; 4] = [
        Screen::Deck,
        Screen::Overview,
        Screen::Agent,
        Screen::PullRequest,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Screen::Deck => "deck",
            Screen::Overview => "overview",
            Screen::Agent => "agent",
            Screen::PullRequest => "pull_request",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|screen| screen.as_str() == value)
    }
}

impl fmt::Display for Screen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The closed set of resolver kinds a param can have.
///
/// It is an enum rather than a string because the kind selects a resolver — so
/// an unknown kind is a row nothing can execute, which is why
/// [`TableError::UnknownParamKind`] refuses it at parse time instead of letting
/// it surface at runtime as nothing happening.
///
/// # The kinds resolve against different things, and that is the point of
/// `spoken_prefix`
///
/// [`ParamKind::AgentRef`] resolves a spoken reference against **live state**:
/// the agent snapshot decides whether *"the tester"* names one agent, none, or
/// several. [`ParamKind::DeckRef`] is the same shape one level up (PRD #1223):
/// the fleet the desktop observes decides whether *"the build box"* names one
/// deck, none, or several — and it is a kind of its own rather than a
/// dialog's private parser because issue #1195's "switch deck" needs exactly
/// the same resolution. [`ParamKind::DirRef`] is that shape again, against the
/// one thing in this app that is a set of names on screen and is NOT in any
/// snapshot: the children the New agent dialog's directory browser is showing
/// (PRD #1223, [`super::VoiceDirectories`]). It never searches — "open dir
/// billing" means the child called billing in the level on screen, and a
/// directory anywhere else on the deck is out of its reach by construction.
/// [`ParamKind::ModeRef`] and [`ParamKind::AgentTypeRef`] are the same shape
/// once more, against the New agent form's two closed sets as they are ON
/// SCREEN ([`super::VoiceNewAgentForm`]): the Mode chips the dialog offers and
/// the agent entries. Two kinds rather than one "choice" kind with the
/// param name picking the set, because the kind is what selects a resolver, and
/// a refusal has to say which of the two had no match.
/// [`ParamKind::OrchestrationRef`] resolves against the orchestrations among
/// the live agents, grouped exactly as the overview groups them into cards —
/// by orchestration id, and an agent with none as a card of its own — and
/// named by the card's title.
/// [`ParamKind::SpokenPrefix`] resolves against **the transcript
/// itself**, and nothing else — it is the words that introduced a dictation,
/// and what it resolves *to* is the rest of what the user said, taken verbatim
/// from the transcript this very utterance produced.
///
/// **A param that is checked against the transcript is a new shape here and it
/// is deliberate** (PRD #802 D6, rebuilt). The alternative was a free-text
/// *content* param, which would mean the model retyping the user's words on
/// their way into an agent's prompt. Marking a boundary is a job a model can do
/// and be checked on; supplying the content is a job it would do and could not
/// be checked on. So the kind exists to make the difference structural rather
/// than a matter of care: every value of this kind goes through
/// [`super::dictation::strip_opening`], which either finds the marked words at
/// the front of our own transcript or refuses.
///
/// [`ParamKind::FilterText`] resolves against the transcript too, from the
/// other side (PR #1451 round 3, change 5): the text for the New agent dialog's
/// directory Filter box. "show only those starting with letter D" means `d`,
/// and no boundary in that sentence has `d` alone after it, so here the model
/// DOES supply the value — and [`super::filter::grounded_filter_text`] holds it
/// to the user's words before anything reaches the box: its words must occur in
/// the transcript, adjacent and in order, or a single letter must be spelled
/// after the word "letter". A value the user did not say is refused, never
/// applied. That is acceptable here where it is not for dictation because the
/// value goes into a visible filter box, changes only which directories are
/// listed, and is quoted back in the report.
///
/// [`ParamKind::CommandText`] is the third kind held to the transcript (PR
/// #1451 round 4, decision D8): the New agent dialog's Command field. The
/// model locates the command in the sentence — "Set the command to devbox run
/// agent." is `devbox run agent` — and
/// [`super::command_text::grounded_command_text`] accepts it only when it
/// occurs in the transcript as written, on word boundaries, and returns the
/// TRANSCRIPT's slice of it: a command the model added a flag to or
/// corrected is not there, so it is refused. Only surrounding quotes and a
/// sentence's trailing full stop are dropped. Unlike filter text it is not
/// lowercased, because a command line is case-sensitive.
///
/// [`ParamKind::AgentKind`] and [`ParamKind::AgentStatus`] are the agent
/// dashboard filter's two closed sets (issue #1496): what kind of agent a row
/// is (an orchestration role, a single agent, or one of the dispatcher and
/// schedule modes) and what it is doing (working,
/// thinking, needs input, waiting, idle, blocked, error). They are this app's own
/// vocabulary rather than names it observed, so they resolve against a fixed
/// list, and an [`ParamKind::AgentTypeRef`] on a row that is not the New agent
/// form's resolves against the agent types the deck knows the same way.
///
/// PRD #2374 adds four for the agent cards. [`ParamKind::OverviewMode`] and
/// [`ParamKind::NeedsYouFilter`] are closed sets of the app's own words, like
/// the dashboard filter's: the dashboard's two views (`table`, `cards`) and
/// the Needs you filter's two states (`on`, `off`), each held to the
/// transcript by its names. [`ParamKind::CardAction`] is the label of one of a
/// card's actions as the user said it, held to the transcript as filter text
/// is; the webview matches it against that card's actions. [`ParamKind::ReplyText`]
/// is a reply to a card's agent, or (issue #2616) a message to a Fleet
/// dispatcher, held to the transcript as a command is and taken from the
/// transcript's own slice, so the words sent are the user's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    AgentRef,
    DeckRef,
    DirRef,
    ModeRef,
    AgentTypeRef,
    OrchestrationRef,
    SpokenPrefix,
    FilterText,
    CommandText,
    AgentKind,
    AgentStatus,
    OverviewMode,
    NeedsYouFilter,
    CardAction,
    ReplyText,
}

impl ParamKind {
    pub const ALL: [ParamKind; 15] = [
        ParamKind::AgentRef,
        ParamKind::DeckRef,
        ParamKind::DirRef,
        ParamKind::ModeRef,
        ParamKind::AgentTypeRef,
        ParamKind::OrchestrationRef,
        ParamKind::SpokenPrefix,
        ParamKind::FilterText,
        ParamKind::CommandText,
        ParamKind::AgentKind,
        ParamKind::AgentStatus,
        ParamKind::OverviewMode,
        ParamKind::NeedsYouFilter,
        ParamKind::CardAction,
        ParamKind::ReplyText,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ParamKind::AgentRef => "agent_ref",
            ParamKind::DeckRef => "deck_ref",
            ParamKind::DirRef => "dir_ref",
            ParamKind::ModeRef => "mode_ref",
            ParamKind::AgentTypeRef => "agent_type_ref",
            ParamKind::OrchestrationRef => "orchestration_ref",
            ParamKind::SpokenPrefix => "spoken_prefix",
            ParamKind::FilterText => "filter_text",
            ParamKind::CommandText => "command_text",
            ParamKind::AgentKind => "agent_kind",
            ParamKind::AgentStatus => "agent_status",
            ParamKind::OverviewMode => "overview_mode",
            ParamKind::NeedsYouFilter => "needs_you_filter",
            ParamKind::CardAction => "card_action",
            ParamKind::ReplyText => "reply_text",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// Whether a value of this kind is one of the NAMES the app observed — an
    /// agent, a deck, a directory on screen, a Mode chip, an agent the
    /// New agent form offers, an orchestration (PRD #1223, audit finding A1).
    ///
    /// Such a param is resolvable only when the model was shown the names it
    /// resolves against, so with the voice settings' `labels = "withheld"` a
    /// row that takes one reports itself unavailable instead of resolving
    /// against a model that saw none of them. Exhaustive, so a new kind has to
    /// decide which side it is on.
    pub fn names_something_observed(self) -> bool {
        match self {
            ParamKind::AgentRef
            | ParamKind::DeckRef
            | ParamKind::DirRef
            | ParamKind::ModeRef
            | ParamKind::AgentTypeRef
            | ParamKind::OrchestrationRef => true,
            // The user's own words, verified against the transcript; nothing
            // observed is involved.
            ParamKind::SpokenPrefix | ParamKind::FilterText | ParamKind::CommandText => false,
            // This app's own closed vocabulary (issue #1496), the same on
            // every deck: nothing observed is involved.
            ParamKind::AgentKind | ParamKind::AgentStatus => false,
            // PRD #2374 — the dashboard's view and the cards' Needs you
            // filter are this app's own closed vocabulary; a card action's
            // label and a reply are the user's words, held to the transcript.
            // The agent the two name is an `agent_ref` of its own.
            ParamKind::OverviewMode
            | ParamKind::NeedsYouFilter
            | ParamKind::CardAction
            | ParamKind::ReplyText => false,
        }
    }
}

impl fmt::Display for ParamKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a row needs besides a screen — the closed set the `requires` column
/// draws from (PRD #1223).
///
/// # Why this is a column and not a fourth `Screen`
///
/// [`Screen`] is `DeckView`, and a dialog is not a view: the New agent dialog
/// is a `useState` in the overview, mounted over it. Its directory browser is
/// the first thing the table addresses INSIDE a mounted dialog rather than at
/// app level, and the facts a row there depends on — is a listing on screen,
/// does it have a parent — are not screens at all. A pseudo-screen would have
/// made `overview` stop meaning "the overview", so every `screens =
/// ["overview"]` row would silently stop being callable while the dialog was
/// up. A second column leaves the first one meaning what it says.
///
/// Each one is answered by what the webview DECLARED with the utterance
/// ([`super::VoiceDirectories`]), never by a guess: absent declaration, every
/// requirement but one is unmet and the row is `callable: false`, which is what
/// "dispatching into a closed dialog" is refused as. The one is
/// [`Requirement::NewAgentDialogClosed`], which is the ABSENCE of a
/// declaration and so is met exactly then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    /// The dialog is showing a directory listing: open, a deck chosen, a
    /// listing landed, and no start in flight.
    DirectoryListing,
    /// That listing has a parent — `..` is on screen. Implies
    /// [`Requirement::DirectoryListing`].
    ParentDirectory,
    /// The New agent form's fields are live: the dialog is open with a deck
    /// and a directory chosen, no start in flight, and no start confirmation
    /// showing — the state in which a click on a chip or the picker would take.
    NewAgentForm,
    /// The New agent dialog is open at all — whatever state its form is in.
    /// What a spoken "start it" needs, because an incomplete form is a
    /// sentence the dialog says ("choose a directory first"), not a hint about
    /// being somewhere else.
    NewAgentDialog,
    /// The New agent dialog is NOT open — what opening it needs (PRD #1223).
    /// `open_new_agent` used to be callable over an open dialog, which the
    /// overview does not serve, so a model that read "Start agent" (the
    /// dialog's own button) as that row got "That command is not wired to
    /// anything in this build." Held to this, such a pick is not callable and
    /// `unavailable_redirects` hands it to the start the words asked for.
    NewAgentDialogClosed,
    /// The "Let agents stop the deck?" question is on screen (PRD #1886), so
    /// its two answers can be spoken. Declared by the dialog itself through
    /// [`super::agent_permission_dialog`] rather than with each utterance: the
    /// question can open between two utterances on any screen, and its answers
    /// are the only rows that need it. The webview's action also refuses when
    /// no question is showing, so a stale declaration answers nothing.
    AgentPermissionDialog,
}

impl Requirement {
    pub const ALL: [Requirement; 6] = [
        Requirement::DirectoryListing,
        Requirement::ParentDirectory,
        Requirement::NewAgentForm,
        Requirement::NewAgentDialog,
        Requirement::NewAgentDialogClosed,
        Requirement::AgentPermissionDialog,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Requirement::DirectoryListing => "directory_listing",
            Requirement::ParentDirectory => "parent_directory",
            Requirement::NewAgentForm => "new_agent_form",
            Requirement::NewAgentDialog => "new_agent_dialog",
            Requirement::NewAgentDialogClosed => "new_agent_dialog_closed",
            Requirement::AgentPermissionDialog => "agent_permission_dialog",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The requirement as a user-facing clause — "while the New agent dialog
    /// is open" — for a refusal that depends on it
    /// ([`CommandRow::whole_while`]).
    pub fn while_phrase(self) -> &'static str {
        match self {
            Requirement::DirectoryListing => "while a directory listing is showing",
            Requirement::ParentDirectory => "while a directory with a parent is showing",
            Requirement::NewAgentForm => "while the New agent form is open",
            Requirement::NewAgentDialog => "while the New agent dialog is open",
            Requirement::NewAgentDialogClosed => "while the New agent dialog is closed",
            Requirement::AgentPermissionDialog => {
                "while the deck is asking whether agents may stop it"
            }
        }
    }

    /// Whether what the webview declared meets this requirement.
    pub fn met_by(
        self,
        directories: Option<&VoiceDirectories>,
        new_agent: Option<&VoiceNewAgent>,
    ) -> bool {
        match self {
            Requirement::DirectoryListing => directories.is_some(),
            Requirement::ParentDirectory => directories.is_some_and(|listing| listing.has_parent),
            Requirement::NewAgentForm => new_agent.is_some_and(|dialog| dialog.form.is_some()),
            Requirement::NewAgentDialog => new_agent.is_some(),
            Requirement::NewAgentDialogClosed => new_agent.is_none(),
            Requirement::AgentPermissionDialog => super::agent_permission_dialog::shown(),
        }
    }

    /// Whether the webview's pending-answer staleness check notices this
    /// requirement changing while an answer is in flight — and so whether a
    /// row may key `whole_while` on it (issue #1248).
    ///
    /// A contextual strictness is only sound if an answer judged under one
    /// side of the requirement can never be applied on the other. That check
    /// is `sameNewAgentDeclaration` in `desktop/src/components/
    /// VoiceControlPanel.tsx`, which refuses a pending answer
    /// (`DIALOG_MOVED_ON`) when the New agent declaration's two presences
    /// differ: the dialog's, and its form's. So the requirements [`met_by`]
    /// answers from those two presences alone are covered, and the directory
    /// ones — answered from the listing, which that check does not compare —
    /// are not. Exhaustive, so a new requirement has to decide which side it
    /// is on; one that says `true` has to be compared there as well.
    ///
    /// [`met_by`]: Requirement::met_by
    pub fn rechecked_before_dispatch(self) -> bool {
        match self {
            Requirement::NewAgentForm
            | Requirement::NewAgentDialog
            | Requirement::NewAgentDialogClosed => true,
            Requirement::DirectoryListing
            | Requirement::ParentDirectory
            | Requirement::AgentPermissionDialog => false,
        }
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One declared parameter of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSpec {
    pub name: String,
    pub kind: ParamKind,
    /// Whether the row still dispatches when the model supplies no value
    /// (`optional = true` in the TOML; absent means required).
    ///
    /// **Neither absence nor failure refuses the action for an optional
    /// param.** *"new agent"* with no deck named opens the dialog with nothing
    /// preselected, which is a complete command. A value that fails — not
    /// grounded in what the user said, matching nothing, matching several —
    /// is DROPPED and the row dispatches without it, with the report saying
    /// what was left out (`outcome::Unmet::dropped_note`): *"new agent on the
    /// ghost box"* opens the dialog and says no deck matches. This used to
    /// refuse the whole action, which turned a deck the model invented for
    /// "Create a new agent" into a refusal of a command the user did ask for.
    /// A required param that fails still refuses.
    ///
    /// A report may not interpolate an optional param
    /// ([`TableError::OptionalPlaceholder`]): with nothing supplied there is
    /// nothing to put in the sentence.
    pub optional: bool,
}

/// One row: a command the model may pick and the app may dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRow {
    pub id: String,
    /// A prompt the model picks on, not documentation. Never shown to the user
    /// — the user-facing wording is [`CommandRow::report`] and
    /// [`CommandRow::unavailable_hint`].
    pub description: String,
    /// The frontend action registry entry to dispatch (M2). Stringly typed on
    /// purpose, with M3's guard keeping it honest — a typed enum would make
    /// adding a command cost a variant and a match arm, which is *implementation*,
    /// and "a new command changes no implementation" is the whole design.
    ///
    /// **What a new command DOES cost was measured by M8 and is not zero:** seven
    /// files, five of them test-only, because nine tests in this crate pin the
    /// shipped row set **by value**. That is this file's own choice — the shape
    /// of the shipped table is pinned rather than described — so the cost is one
    /// edit per place the row set is written down, and not plumbing left undone.
    pub invoke: String,
    /// Where the command can run. **Empty means everywhere**, which is what an
    /// absent `screens` key parses to.
    pub screens: Vec<Screen>,
    /// What else must hold for the row to run (PRD #1223). **Empty means
    /// nothing**, which is what an absent `requires` key parses to — every row
    /// that predates the column reads exactly as it did.
    pub requires: Vec<Requirement>,
    pub unavailable_hint: String,
    /// The sentence a successful dispatch shows — the pipeline's stage 6.
    ///
    /// **Named `report` rather than `confirmation` deliberately.** PRD #802's
    /// D5 is *destructive commands behind confirmation*, so rows in this same
    /// file will later carry a genuine confirm-before-acting flag, and the two
    /// are close to opposite: this describes an action that happened, that one
    /// blocks an action before it does. `commands.toml` says so at the column.
    pub report: String,
    /// What the row does, in the user's terms — "open a directory" — for the
    /// refusal of a pick the user's words did not ask for (PRD #1223). That
    /// sentence used to quote [`CommandRow::id`], and `nothing in that asks
    /// for "open_dir"` is meaningless to the person who hears it; the first
    /// real use of the directory browser met exactly that. A verb phrase that
    /// follows "asks to", so no leading capital and no trailing period, and
    /// never the id: the parser refuses one that contains an `_`
    /// ([`TableError::InternalAsksTo`]).
    pub asks_to: String,
    /// A phrasing that DOES ask for this row, offered in the same refusal —
    /// "open {dir}". A `{param}` placeholder is filled with what the model
    /// heard for that param only when the user said every word of it, and the
    /// suggestion is left out otherwise, so the sentence never repeats a value
    /// the model supplied on its own.
    pub try_saying: String,
    pub params: Vec<ParamSpec>,
    /// How the meaning check reads the transcript for THIS action (PRD #1733)
    /// — the `meaning` column, or the `ungrounded` reason. See [`Meaning`].
    pub meaning: Meaning,
    /// The context in which a reversible row is read as strictly as an
    /// irreversible one — the `whole_while` column (PRD #1223, closing audit
    /// H1, kept by PRD #1733). `None` for every row but `open_deck` and
    /// `close`, both keyed on the New agent dialog. See
    /// [`CommandRow::meaning_for`].
    pub whole_while: Option<Requirement>,
    /// A refuse-only guard: the transcript must contain one of these, or a
    /// pick of the row is refused whatever the meaning check said — the
    /// `must_name` column (PRD #1733; `heard_as_also` before it, PRD #1223).
    /// Empty for every row but `close_orchestration`.
    ///
    /// **Why a word list survives here.** `close_orchestration` stops every
    /// role of a run at once, and its verbs are the words a user closes a VIEW
    /// with. The meaning check is told that ambiguity resolves to the view,
    /// but it is a model and can be wrong; this guard is the code half of that
    /// rule, so a destructive multi-agent stop needs the orchestration or run
    /// NAMED as well. It only ever refuses: its cost is a paraphrase that names
    /// no run ("stop all of them") being refused — and that refusal is the
    /// harmless direction — never a stop. Only parsed words of the row's own
    /// id or description ([`TableError::ForeignWord`]).
    pub must_name: Vec<String>,
    /// A refuse-only guard: a pick of the row is refused when the transcript
    /// contains one of these, whatever the meaning check said — the
    /// `must_not_say` column (PRD #1733). Empty for every row but
    /// `stop_agent`, whose entry is "close".
    ///
    /// **Why a word list survives here.** D1 (PRD #1223): when words could
    /// mean closing a view or stopping something they mean the view, and a
    /// destructive action needs wording that can only mean destruction. The
    /// dashboard row's stop button is labelled "Close <name> agent" (issue
    /// #1045), and the meaning check, reading the row's description, answered
    /// "Close tester agent" as a stop in 5 of 5 runs on `gpt-5-mini`
    /// (2026-10-20) — so the rule is held in code, not left to a model. It
    /// only ever refuses, and the refused pick is then eligible to be read as
    /// `close` when the meaning check answers `close` yes
    /// (`outcome::UNGROUNDED_READS_AS`), which stops nothing; its cost is a
    /// sentence that says "close" and also asks to stop ("close the pane and
    /// stop the tester") being refused, which the user repeats as a stop.
    pub must_not_say: Vec<String>,
    /// The words that usually carry this action — the `action_words` column
    /// (PRD #1733; part of what `heard_as` was). **Never read to decide
    /// whether the user asked for the action**: that is the meaning check's.
    /// They are set aside before the transcript is read as a REFERENCE, so the
    /// verb of "open Mercury" is not read as a fact about an agent called
    /// Open, and the "switch" of "switch daemon" does not name a daemon called
    /// Switch. Present only on the rows whose references are read that way;
    /// `voice_table_action_words_are_the_reference_readers_set` pins which.
    pub action_words: Vec<String>,
    /// The row that answers the same words where this one cannot run — the
    /// `unavailable_redirects` column (PRD #1223, D3; named `unavailable_opens`
    /// while its only use opened something). A pick of this row that is not
    /// callable dispatches that row instead when it is callable and the meaning
    /// check finds the words ask for the target, by its own `yes` (`outcome`'s
    /// `reaches`) — with no params, or, for a target that requires one, with
    /// the pick's own. Four rows use it: `clear_dashboard_filter` →
    /// `clear_directory_filter` (its row in `commands.toml` says why), and
    /// three across the New agent dialog's one boundary:
    ///
    /// - `start_new_agent` → `open_new_agent`: a bare "start it" with the
    ///   dialog closed was answered with the start row in every measured run,
    ///   whatever its description said, and "Not here — say 'new agent' first"
    ///   is a sentence the target row makes unnecessary.
    /// - `open_new_agent` → `start_new_agent`: with the dialog OPEN, "Start
    ///   agent" (its button) and "Start the new agent" were answered with the
    ///   opener, which the open dialog cannot serve. The start is reached only
    ///   when the meaning check finds the words ask for the start itself —
    ///   what lets it start without a confirmation at all — so the redirect
    ///   adds no path to a start that saying "start it" did not already have.
    /// - `switch_deck` → `choose_deck` (#1260): with the dialog open, "use the
    ///   build box deck" was answered with the app's Daemon selector, which the
    ///   dialog blocks, in 13 of 15 measured runs. The dialog's own Daemon
    ///   field takes the same `deck` and answers the same words, so the pick is
    ///   resolved as that row's — against the decks a new agent can start on.
    ///
    /// None can chain: each redirects only where its target is callable, the
    /// first two's requirements are exact complements, and `choose_deck` and
    /// `clear_directory_filter` redirect nowhere. The parser holds the target to existing, being
    /// another row, and taking no required param or exactly the redirecting
    /// row's params by name and kind ([`TableError::UnknownUnavailableRedirect`]).
    pub unavailable_redirects: Option<String>,
    /// PRD #2557 — whether the agent dashboard this row speaks of offers the
    /// Fleet view. `true` as parsed; `false` in every row of [`table_for`]'s
    /// table for a window whose `show_desktop_fleet_view()` is off, where
    /// [`ParamKind::OverviewMode`] then neither resolves nor names the fleet.
    /// Not a column: what a row says about Fleet is the presentation gate's
    /// to decide, never the table author's.
    pub offers_fleet_view: bool,
}

/// How a row's ACTION is held against the transcript before it dispatches
/// (PRD #1733) — the `meaning` / `ungrounded` columns.
///
/// **Why the action is held at all.** The model is shown names from
/// repositories, configuration files and remote machines, and a name can be
/// written to steer it (PRD #1223, closing audit F1). A row with no reference
/// — `submit_prompt`, which presses Enter in the open agent's prompt,
/// `go_to_parent`, `close`, `voice_off` — has nothing else to hold against the
/// transcript, so every pick is checked: a separate model call, shown ONLY the
/// transcript and this row's own `asks_to` and `description`
/// ([`super::meaning`]), answers whether the user's words ask for it. Before
/// PRD #1733 that was a word list per row (`heard_as`), which also refused
/// every phrasing nobody had listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Meaning {
    /// Asked for when the sentence asks for it in any words — the default.
    Asks,
    /// Asked for only when the WHOLE sentence is a request for it and nothing
    /// else (PRD #1223, closing audit G1, now asked of meaning). For a row
    /// whose action cannot be taken back; every row using it, and why, is
    /// pinned by `voice_table_whole_utterance_rows_are_the_deliberate_set`.
    /// Do not reach for it on an ordinary row: a sentence that asks for two
    /// things is refused outright.
    Whole,
    /// Asked for only by a sentence that opens by asking to write into an
    /// agent's prompt, the rest being what to write — `dictate_to_agent`'s
    /// rule, and [`super::meaning::Strictness::Write`] says why a write
    /// needs one of its own.
    Write,
    /// The row cannot be checked against words, and this is why. Enumerated
    /// per row, like a `no_voice` reason, rather than being an implicit
    /// exemption; `voice_table_no_row_is_exempt_from_action_grounding` pins
    /// the set, which is empty.
    Exempt(String),
}

impl Meaning {
    /// The strictness the meaning check asks with, or `None` for an exempt row.
    pub fn strictness(&self) -> Option<super::meaning::Strictness> {
        use super::meaning::Strictness;
        match self {
            Meaning::Asks => Some(Strictness::Asks),
            Meaning::Whole => Some(Strictness::Whole),
            Meaning::Write => Some(Strictness::Write),
            Meaning::Exempt(_) => None,
        }
    }
}

impl CommandRow {
    /// How strictly the meaning check reads the transcript for this row with
    /// `directories` and `new_agent` declared, and the requirement that made
    /// it stricter, if one did: [`Meaning::Whole`] while
    /// [`CommandRow::whole_while`] is met, the row's own
    /// [`CommandRow::meaning`] otherwise. `None` for an exempt row.
    ///
    /// # Why strictness needs a context at all (closing audit H1)
    ///
    /// `close` closes a VIEW, and a view reopens — until the view is the New
    /// agent dialog, whose form a close keeps only as a draft the overview
    /// holds (#1247). So the same row is reversible over an agent's pane and
    /// costly over a filled form, and the declaration that says which is the
    /// one the webview already sends with every utterance.
    pub fn meaning_for(
        &self,
        directories: Option<&VoiceDirectories>,
        new_agent: Option<&VoiceNewAgent>,
    ) -> Option<(super::meaning::Strictness, Option<Requirement>)> {
        let own = self.meaning.strictness()?;
        Some(
            match self
                .whole_while
                .filter(|requirement| requirement.met_by(directories, new_agent))
            {
                Some(requirement) => (super::meaning::Strictness::Whole, Some(requirement)),
                None => (own, None),
            },
        )
    }

    /// Whether this row can run on `screen`.
    ///
    /// An empty `screens` list is "available everywhere" rather than "available
    /// nowhere", so an absent column is the permissive default.
    pub fn callable_on(&self, screen: Screen) -> bool {
        self.screens.is_empty() || self.screens.contains(&screen)
    }

    /// Whether this row can run on `screen` with `directories` and
    /// `new_agent` declared: the screen rule AND every
    /// [`CommandRow::requires`] entry. One refusal for both halves — the row's
    /// `unavailable_hint` — because from where the user stands both are "not
    /// here".
    pub fn callable(
        &self,
        screen: Screen,
        directories: Option<&VoiceDirectories>,
        new_agent: Option<&VoiceNewAgent>,
    ) -> bool {
        self.callable_on(screen)
            && self
                .requires
                .iter()
                .all(|requirement| requirement.met_by(directories, new_agent))
    }
}

/// The parsed table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandTable {
    commands: Vec<CommandRow>,
}

impl CommandTable {
    /// Parse a table from TOML, refusing each malformation by name.
    ///
    /// Every rejection is its own [`TableError`] variant rather than a generic
    /// parse failure, because these are read by whoever just edited the table
    /// and "invalid TOML" does not say which row or which column.
    pub fn parse(source: &str) -> Result<Self, TableError> {
        let raw: RawTable =
            toml_edit::de::from_str(source).map_err(|error| TableError::Malformed {
                detail: error.to_string(),
            })?;

        let mut commands: Vec<CommandRow> = Vec::with_capacity(raw.commands.len());
        for (index, row) in raw.commands.into_iter().enumerate() {
            let id = row
                .id
                .filter(|id| !id.trim().is_empty())
                .ok_or(TableError::MissingId { index })?;
            if id == NO_MATCH_ACTION {
                return Err(TableError::ReservedId { id });
            }
            if commands.iter().any(|existing| existing.id == id) {
                return Err(TableError::DuplicateId { id });
            }

            let invoke = row
                .invoke
                .filter(|invoke| !invoke.trim().is_empty())
                .ok_or_else(|| TableError::MissingInvoke { id: id.clone() })?;
            let description = required(row.description, &id, "description")?;
            let unavailable_hint = required(row.unavailable_hint, &id, "unavailable_hint")?;
            let report = required(row.report, &id, "report")?;
            let asks_to = required(row.asks_to, &id, "asks_to")?;
            let try_saying = required(row.try_saying, &id, "try_saying")?;
            // The column exists to keep the id out of a user-facing sentence,
            // so an id-shaped value is refused rather than trusted to review.
            if asks_to.contains('_') {
                return Err(TableError::InternalAsksTo {
                    id: id.clone(),
                    asks_to,
                });
            }

            let mut screens = Vec::new();
            for screen in row.screens.unwrap_or_default() {
                let parsed = Screen::parse(&screen).ok_or_else(|| TableError::UnknownScreen {
                    id: id.clone(),
                    screen: screen.clone(),
                })?;
                if !screens.contains(&parsed) {
                    screens.push(parsed);
                }
            }

            let mut requires = Vec::new();
            for requirement in row.requires.unwrap_or_default() {
                let parsed = Requirement::parse(&requirement).ok_or_else(|| {
                    TableError::UnknownRequirement {
                        id: id.clone(),
                        requirement: requirement.clone(),
                    }
                })?;
                if !requires.contains(&parsed) {
                    requires.push(parsed);
                }
            }

            let mut params: Vec<ParamSpec> = Vec::with_capacity(row.params.len());
            for (param_index, param) in row.params.into_iter().enumerate() {
                let name = param
                    .name
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(|| TableError::MissingParamName {
                        id: id.clone(),
                        index: param_index,
                    })?;
                let kind_text = param.kind.unwrap_or_default();
                let kind =
                    ParamKind::parse(&kind_text).ok_or_else(|| TableError::UnknownParamKind {
                        id: id.clone(),
                        param: name.clone(),
                        kind: kind_text,
                    })?;
                if params.iter().any(|existing| existing.name == name) {
                    return Err(TableError::DuplicateParam {
                        id: id.clone(),
                        param: name,
                    });
                }
                // The placeholder check below needs this, so a report that
                // interpolates an optional param is refused before it can
                // render with a hole in it.
                let optional = param.optional.unwrap_or(false);
                params.push(ParamSpec {
                    name,
                    kind,
                    optional,
                });
            }

            // The report is the one column with a stringly reference INSIDE
            // it, so it gets the same treatment `invoke` gets from M3's guard:
            // a placeholder naming no declared param is refused here rather
            // than rendering as a literal `{agent}` to the user.
            for placeholder in placeholders(&report, &id, "report")? {
                match params.iter().find(|param| param.name == placeholder) {
                    None => {
                        return Err(TableError::UnknownPlaceholder {
                            id: id.clone(),
                            placeholder,
                        });
                    }
                    Some(param) if param.optional => {
                        return Err(TableError::OptionalPlaceholder {
                            id: id.clone(),
                            placeholder,
                        });
                    }
                    Some(_) => {}
                }
            }

            // A row is checked by meaning unless it says why not, so no row is
            // exempt by omission; `meaning` absent is the reversible check.
            let meaning = match (row.meaning, row.ungrounded) {
                (Some(_), Some(_)) => {
                    return Err(TableError::ConflictingGrounding { id: id.clone() });
                }
                (None, Some(reason)) => {
                    if reason.trim().is_empty() {
                        return Err(TableError::MissingGrounding { id: id.clone() });
                    }
                    Meaning::Exempt(reason)
                }
                (None, None) => Meaning::Asks,
                (Some(meaning), None) => match meaning.as_str() {
                    "asks" => Meaning::Asks,
                    "whole" => Meaning::Whole,
                    "write" => Meaning::Write,
                    _ => {
                        return Err(TableError::UnknownMeaning {
                            id: id.clone(),
                            meaning,
                        });
                    }
                },
            };
            // Drawn from the row's own words, so neither list can quietly grow
            // a word the model is never told the row is about.
            let own_words = |column: &'static str,
                             phrases: Vec<String>|
             -> Result<Vec<String>, TableError> {
                if phrases.is_empty() {
                    return Err(TableError::ForeignWord {
                        id: id.clone(),
                        column,
                        phrase: String::new(),
                    });
                }
                let own = spoken_words(&format!("{id} {description}"));
                for phrase in &phrases {
                    let words = spoken_words(phrase);
                    if words.is_empty() || !own.windows(words.len()).any(|window| window == words) {
                        return Err(TableError::ForeignWord {
                            id: id.clone(),
                            column,
                            phrase: phrase.clone(),
                        });
                    }
                }
                Ok(phrases)
            };

            let whole_while = match row.whole_while {
                None => None,
                Some(requirement) => {
                    if meaning != Meaning::Asks {
                        return Err(TableError::MisplacedWholeWhile { id: id.clone() });
                    }
                    let requires = Requirement::parse(&requirement).ok_or_else(|| {
                        TableError::UnknownRequirement {
                            id: id.clone(),
                            requirement: requirement.clone(),
                        }
                    })?;
                    // A context the staleness check cannot see would let an
                    // answer judged on one side of it dispatch on the other.
                    if !requires.rechecked_before_dispatch() {
                        return Err(TableError::UnrecheckedWholeWhile {
                            id: id.clone(),
                            requirement: requires,
                        });
                    }
                    Some(requires)
                }
            };
            let must_name = match row.must_name {
                None => Vec::new(),
                Some(phrases) => own_words("must_name", phrases)?,
            };
            let must_not_say = match row.must_not_say {
                None => Vec::new(),
                Some(phrases) => own_words("must_not_say", phrases)?,
            };
            let action_words = match row.action_words {
                None => Vec::new(),
                Some(phrases) => own_words("action_words", phrases)?,
            };

            // The suggestion: each placeholder names a REQUIRED param, as a
            // report's does.
            for placeholder in placeholders(&try_saying, &id, "try_saying")? {
                if !params
                    .iter()
                    .any(|param| param.name == placeholder && !param.optional)
                {
                    return Err(TableError::TrySayingPlaceholder {
                        id: id.clone(),
                        placeholder,
                    });
                }
            }

            commands.push(CommandRow {
                id,
                description,
                invoke,
                screens,
                requires,
                unavailable_hint,
                report,
                asks_to,
                try_saying,
                params,
                meaning,
                whole_while,
                must_name,
                must_not_say,
                action_words,
                unavailable_redirects: row.unavailable_redirects,
                offers_fleet_view: true,
            });
        }

        // Checked once every row exists, since a target may come later.
        for row in &commands {
            let Some(target) = row.unavailable_redirects.as_deref() else {
                continue;
            };
            // Dispatched with no params, or — when it requires one — with the
            // pick's own, so it must take none, or exactly the same (names,
            // kinds AND optionality: an optional param handed to a target that
            // requires it may be absent), or only optional ones when the pick
            // requires none either. A target with optional params is
            // dispatched only when the pick carries no value, which a pick
            // with a required param always does — and one declaring the pick's
            // required param as optional is a mismatch the author should see.
            let same_params = |candidate: &CommandRow| {
                let shape = |row: &CommandRow| {
                    let mut shape: Vec<(String, ParamKind, bool)> = row
                        .params
                        .iter()
                        .map(|param| (param.name.clone(), param.kind, param.optional))
                        .collect();
                    shape.sort_by(|a, b| a.0.cmp(&b.0));
                    shape
                };
                shape(candidate) == shape(row)
            };
            let none_required = |row: &CommandRow| row.params.iter().all(|param| param.optional);
            let valid = target != row.id
                && commands.iter().any(|candidate| {
                    candidate.id == target
                        && (candidate.params.is_empty()
                            || (none_required(candidate) && none_required(row))
                            || same_params(candidate))
                });
            if !valid {
                return Err(TableError::UnknownUnavailableRedirect {
                    id: row.id.clone(),
                    target: target.to_string(),
                });
            }
        }

        Ok(Self { commands })
    }

    pub fn rows(&self) -> &[CommandRow] {
        &self.commands
    }

    pub fn row(&self, id: &str) -> Option<&CommandRow> {
        self.commands.iter().find(|row| row.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }
}

fn required(value: Option<String>, id: &str, field: &'static str) -> Result<String, TableError> {
    value
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| TableError::MissingField {
            id: id.to_string(),
            field,
        })
}

/// A text's words, lowercased, with every non-alphanumeric character spoken as
/// a space — so `billing.api`, `billing-api` and `Orch: review` are the
/// words a transcriber writes for them. The one tokenisation the word checks
/// share: the parser's own-words check here, and `outcome`'s transcript
/// checks.
pub(crate) fn spoken_words(text: &str) -> Vec<String> {
    text.chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// The `{name}` placeholders in a report or a `try_saying`, in order.
///
/// There is no escape for a literal `{` and nothing in the table needs one; an
/// unclosed brace is refused rather than passed through, so a report that
/// looks interpolated and is not cannot reach a user.
fn placeholders(text: &str, id: &str, column: &'static str) -> Result<Vec<String>, TableError> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let close = after.find('}').ok_or_else(|| TableError::MalformedReport {
            id: id.to_string(),
            column,
            detail: "an opening `{` with no closing `}`".to_string(),
        })?;
        let name = after[..close].trim().to_string();
        if name.is_empty() {
            return Err(TableError::MalformedReport {
                id: id.to_string(),
                column,
                detail: "an empty `{}` placeholder".to_string(),
            });
        }
        found.push(name);
        rest = &after[close + 1..];
    }
    Ok(found)
}

/// Every way the table can be refused.
///
/// Named individually because the reader is whoever just edited
/// `commands.toml`: "invalid TOML" does not say which row or which column, and
/// a row that parses but cannot be dispatched is the failure this whole design
/// exists to keep off the runtime path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableError {
    /// Not valid TOML, a value of the wrong type, or a column that is not one
    /// of the table's own (the raw shape is `deny_unknown_fields`, so a typo'd
    /// column is refused rather than silently ignored).
    Malformed { detail: String },
    /// A row with no `id`, named by position because it has no name.
    MissingId { index: usize },
    /// A row claiming the reserved "none of these" action.
    ReservedId { id: String },
    /// Two rows sharing an `id`.
    DuplicateId { id: String },
    /// A row with no `invoke`: nothing could dispatch it.
    MissingInvoke { id: String },
    /// A row missing one of the other required columns.
    MissingField { id: String, field: &'static str },
    /// A `screens` entry that is not one of the three `DeckView` kinds.
    UnknownScreen { id: String, screen: String },
    /// A `requires` entry outside the closed [`Requirement`] set.
    UnknownRequirement { id: String, requirement: String },
    /// A param `kind` outside the closed resolver set.
    UnknownParamKind {
        id: String,
        param: String,
        kind: String,
    },
    /// A param with no `name`.
    MissingParamName { id: String, index: usize },
    /// Two params of one row sharing a `name`.
    DuplicateParam { id: String, param: String },
    /// A `report` placeholder naming no declared param.
    UnknownPlaceholder { id: String, placeholder: String },
    /// A `report` placeholder naming an OPTIONAL param, which would render
    /// as a literal `{name}` whenever the user named nothing.
    OptionalPlaceholder { id: String, placeholder: String },
    /// A `report` or `try_saying` whose braces do not pair up.
    MalformedReport {
        id: String,
        column: &'static str,
        detail: String,
    },
    /// An `asks_to` that looks like an internal id — it contains an `_` —
    /// in the one column that exists to keep ids out of what the user reads.
    InternalAsksTo { id: String, asks_to: String },
    /// A `try_saying` placeholder naming no declared param, or an optional
    /// one: either would leave a hole in the suggestion.
    TrySayingPlaceholder { id: String, placeholder: String },
    /// A row whose `ungrounded` reason is blank: nothing would say why it is
    /// exempt from the meaning check.
    MissingGrounding { id: String },
    /// A row declaring both a `meaning` and an `ungrounded` reason.
    ConflictingGrounding { id: String },
    /// A `meaning` outside `asks`, `whole` and `write`.
    UnknownMeaning { id: String, meaning: String },
    /// An `action_words`, `must_name` or `must_not_say` entry that is not
    /// words of the row's own `id` or `description`, or an empty list.
    ForeignWord {
        id: String,
        column: &'static str,
        phrase: String,
    },
    /// A `whole_while` on a row that is not read with `meaning = "asks"` —
    /// there is nothing for a context to make stricter.
    MisplacedWholeWhile { id: String },
    /// A `whole_while` keyed on a requirement the pending-answer staleness
    /// check does not compare ([`Requirement::rechecked_before_dispatch`]),
    /// so an answer judged before it changed could still dispatch after
    /// (issue #1248).
    UnrecheckedWholeWhile {
        id: String,
        requirement: Requirement,
    },
    /// An `unavailable_redirects` naming no row, the row itself, or a row
    /// with params that differ from the redirecting row's (name, kind or
    /// optionality) when either of the two requires one — none of which a
    /// redirect can dispatch with no params or with the pick's own.
    UnknownUnavailableRedirect { id: String, target: String },
}

impl fmt::Display for TableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TableError::Malformed { detail } => {
                write!(f, "the command table is not valid: {detail}")
            }
            TableError::MissingId { index } => {
                write!(f, "command #{index} has no `id`")
            }
            TableError::ReservedId { id } => write!(
                f,
                "command `{id}` claims the reserved `{NO_MATCH_ACTION}` action, which means \"none of these\""
            ),
            TableError::DuplicateId { id } => write!(f, "two commands share the id `{id}`"),
            TableError::MissingInvoke { id } => {
                write!(
                    f,
                    "command `{id}` has no `invoke`, so nothing could dispatch it"
                )
            }
            TableError::MissingField { id, field } => {
                write!(f, "command `{id}` has no `{field}`")
            }
            TableError::UnknownScreen { id, screen } => write!(
                f,
                "command `{id}` names the unknown screen `{screen}`; the screens are {}",
                joined(Screen::ALL.iter().map(|screen| screen.as_str()))
            ),
            TableError::UnknownRequirement { id, requirement } => write!(
                f,
                "command `{id}` requires the unknown `{requirement}`; the requirements are {}",
                joined(
                    Requirement::ALL
                        .iter()
                        .map(|requirement| requirement.as_str())
                )
            ),
            TableError::UnknownParamKind { id, param, kind } => write!(
                f,
                "command `{id}`'s param `{param}` has the unknown kind `{kind}`; the kinds are {}",
                joined(ParamKind::ALL.iter().map(|kind| kind.as_str()))
            ),
            TableError::MissingParamName { id, index } => {
                write!(f, "command `{id}`'s param #{index} has no `name`")
            }
            TableError::DuplicateParam { id, param } => {
                write!(f, "command `{id}` declares the param `{param}` twice")
            }
            TableError::UnknownPlaceholder { id, placeholder } => write!(
                f,
                "command `{id}`'s report names `{{{placeholder}}}`, which is not one of its params"
            ),
            TableError::OptionalPlaceholder { id, placeholder } => write!(
                f,
                "command `{id}`'s report names `{{{placeholder}}}`, which is optional and so may have nothing to say"
            ),
            TableError::MalformedReport { id, column, detail } => {
                write!(f, "command `{id}`'s {column} has {detail}")
            }
            TableError::InternalAsksTo { id, asks_to } => write!(
                f,
                "command `{id}`'s asks_to `{asks_to}` contains an `_`; it is read by the user, so it names the action in words, never by id"
            ),
            TableError::TrySayingPlaceholder { id, placeholder } => write!(
                f,
                "command `{id}`'s try_saying names `{{{placeholder}}}`, which is not one of its required params"
            ),
            TableError::MissingGrounding { id } => write!(
                f,
                "command `{id}` declares `ungrounded` with no reason; a row is exempt from the meaning check only with one"
            ),
            TableError::ConflictingGrounding { id } => write!(
                f,
                "command `{id}` declares both `meaning` and `ungrounded`; it is one or the other"
            ),
            TableError::UnknownMeaning { id, meaning } => write!(
                f,
                "command `{id}` declares the unknown meaning `{meaning}`; the meanings are `asks`, `whole` and `write`"
            ),
            TableError::ForeignWord { id, column, phrase } => write!(
                f,
                "command `{id}`'s `{column}` entry `{phrase}` is not words of its own id or description"
            ),
            TableError::MisplacedWholeWhile { id } => write!(
                f,
                "command `{id}` declares `whole_while` on a row not read with `meaning = \"asks\"`; only such a row can be made stricter in a context"
            ),
            TableError::UnrecheckedWholeWhile { id, requirement } => write!(
                f,
                "command `{id}` declares `whole_while = \"{requirement}\"`, but a pending answer is not re-checked against `{requirement}` before it dispatches, so an answer judged before it changed could run after; the contexts are {}",
                joined(
                    Requirement::ALL
                        .into_iter()
                        .filter(|requirement| requirement.rechecked_before_dispatch())
                        .map(Requirement::as_str)
                )
            ),
            TableError::UnknownUnavailableRedirect { id, target } => write!(
                f,
                "command `{id}`'s `unavailable_redirects` names `{target}`, which is not another row taking no params, exactly its own (the same names, kinds and optionality), or — when neither requires one — only optional ones"
            ),
        }
    }
}

impl std::error::Error for TableError {}

fn joined<'a>(values: impl Iterator<Item = &'a str>) -> String {
    values
        .map(|value| format!("`{value}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The embedded table, parsed once at first use.
///
/// `OnceLock` at first use rather than eagerly at startup, deliberately. The
/// source is `include_str!`d, so its bytes are fixed when the binary is built
/// and nothing a user does at run time reaches this parse. A failure therefore
/// arrives with a source change — `commands.toml`, the parser above it, or a
/// `toml_edit` bump that changes what its deserializer accepts — rather than
/// with an input, and `voice_table_embedded_table_parses` below refuses each of
/// those under `cargo test-fast --workspace` and therefore in the required
/// `build` job. So for a build that went through that gate, being lazy defers
/// no failure onto a user; it just means a desktop process that never speaks
/// never parses, and voice is opt-in.
///
/// It panics rather than returning a `Result` for the same reason: there is
/// nothing here a caller could handle differently, and a `Result` every
/// call site has to thread would be a permanent cost paid against a case the
/// gate above already refuses. The message names the file and the rejection, so
/// whoever broke the table reads what they broke.
pub fn table() -> &'static CommandTable {
    static TABLE: OnceLock<CommandTable> = OnceLock::new();
    TABLE.get_or_init(|| match CommandTable::parse(TABLE_SOURCE) {
        Ok(table) => table,
        Err(error) => panic!("desktop/src-tauri/src/voice/commands.toml is invalid: {error}"),
    })
}

/// PRD #2557 — the rows only the agent dashboard's Fleet view serves: its
/// Refresh, its buttons and its choices, and (issue #2616) its message field,
/// its checked references and its Items' details. While the Fleet view is hidden
/// (`show_desktop_fleet_view()` off) [`table_for`] leaves them out, so neither
/// the discovery overlay nor the Commands backend sees them.
pub const FLEET_VIEW_ROWS: [&str; 16] = [
    "refresh_fleet_view",
    "press_fleet_control",
    "send_fleet_control_again",
    "press_fleet_control_again",
    "dismiss_fleet_uncertain",
    "pick_fleet_choice",
    "unpick_fleet_choice",
    "clear_fleet_choice",
    "message_fleet_dispatcher",
    "restore_fleet_message",
    "dismiss_fleet_message_warning",
    "cancel_fleet_press",
    "check_fleet_message_again",
    "send_fleet_message_again",
    "open_fleet_reference",
    "toggle_fleet_item",
];

/// The row that switches the dashboard's view, whose wording names the Fleet
/// view as one of them.
const OVERVIEW_MODE_ROW: &str = "set_overview_mode";

/// [`OVERVIEW_MODE_ROW`]'s `description` while the Fleet view is hidden: the
/// two views the dashboard then has, in the words it had before PRD #2557.
/// `commands.toml` holds the wording with the fleet, the one a window showing
/// it reads; graduating the Fleet view deletes this and [`table_for`].
const OVERVIEW_MODE_DESCRIPTION_WITHOUT_FLEET: &str = r#"Switch the agent dashboard between its two views: the table (one row per agent)
and the cards (one card per agent, the agents each one started in a tree under it, showing what
each agent is doing and what it needs). Use when the user asks to show cards, the card view, switch to
cards, show the table, the list view, or back to the table. Set `view` to "table" or "cards".
Showing the dashboard itself is `open_overview`; filtering its rows is `filter_dashboard`. Read
`dashboard` beside this table: while `dashboard.needs_you_only` is true, "show all cards", "show
every card" and "show all" are NOT this one: they turn Needs you only off,
which is `filter_needs_you_cards` with `needs_you` = "off". While it is false and `dashboard.view` is
"table", "show all cards" means this row with `view` = "cards"."#;

/// [`OVERVIEW_MODE_ROW`]'s `asks_to` while the Fleet view is hidden.
const OVERVIEW_MODE_ASKS_TO_WITHOUT_FLEET: &str =
    "switch the agent dashboard between the table and the cards";

/// The table voice offers and resolves against in a window that does, or does
/// not, show the agent dashboard's Fleet view (PRD #2557).
///
/// `show_fleet_view` is an argument rather than a read of the flag, so the
/// command seams in `lib.rs` are where `features::show_desktop_fleet_view()`
/// is called (CLAUDE.md rule 9: gate at the seam), as [`super::schema::hidden_by_flag`]
/// takes `show_deck`. With it on this is [`table`], unchanged. With it off it
/// is the table a build without the Fleet view had: no [`FLEET_VIEW_ROWS`],
/// and [`OVERVIEW_MODE_ROW`] describing two views, with every row's
/// [`CommandRow::offers_fleet_view`] false. It is a presentation gate: it
/// decides what voice offers, sends to the Commands backend and resolves, and
/// changes nothing about what any row does.
pub fn table_for(show_fleet_view: bool) -> &'static CommandTable {
    if show_fleet_view {
        return table();
    }
    static WITHOUT_FLEET_VIEW: OnceLock<CommandTable> = OnceLock::new();
    WITHOUT_FLEET_VIEW.get_or_init(|| CommandTable {
        commands: table()
            .rows()
            .iter()
            .filter(|row| !FLEET_VIEW_ROWS.contains(&row.id.as_str()))
            .map(|row| {
                let mut row = row.clone();
                row.offers_fleet_view = false;
                if row.id == OVERVIEW_MODE_ROW {
                    row.description = OVERVIEW_MODE_DESCRIPTION_WITHOUT_FLEET.to_string();
                    row.asks_to = OVERVIEW_MODE_ASKS_TO_WITHOUT_FLEET.to_string();
                }
                row
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A well-formed single row, for tests that mutate one thing about it.
    fn one_row() -> String {
        [
            "[[commands]]",
            "id = \"open_agent\"",
            "description = \"Open one agent.\"",
            "invoke = \"openAgent\"",
            "screens = [\"deck\"]",
            "unavailable_hint = \"it works from the deck\"",
            "report = \"Opening {agent}.\"",
            "asks_to = \"open an agent\"",
            "try_saying = \"open {agent}\"",
            "meaning = \"asks\"",
            "",
            "[[commands.params]]",
            "name = \"agent\"",
            "kind = \"agent_ref\"",
        ]
        .join("\n")
    }

    #[test]
    fn voice_table_embedded_table_parses() {
        // The gate the `table()` doc comment leans on: a malformed embedded
        // table fails here, in `cargo test-fast --workspace` and so in the
        // required `build` job, rather than at a user's first utterance.
        let table = CommandTable::parse(TABLE_SOURCE).expect("the embedded table parses");
        assert!(!table.is_empty());
        assert_eq!(table, *super::table());
    }

    /// Scenario: load the shipped voice table and check each command's screen
    /// availability, including the navigation and Settings controls in the rail.
    #[test]
    fn voice_table_embedded_table_has_the_rows_the_milestones_build_against() {
        // M2 has to make each `invoke` real and M3's guard has to resolve it,
        // so the shape of the shipped table is pinned rather than described.
        let table = super::table();
        let rows: Vec<(&str, &str, Vec<&str>)> = table
            .rows()
            .iter()
            .map(|row| {
                (
                    row.id.as_str(),
                    row.invoke.as_str(),
                    row.screens.iter().map(|screen| screen.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("open_agent", "openAgent", vec!["deck", "overview"]),
                ("open_overview", "openOverview", vec!["deck", "overview"]),
                (
                    "filter_dashboard",
                    "filterDashboard",
                    vec!["deck", "overview"]
                ),
                // No screens: clearing the filter shows the whole dashboard
                // from wherever it is said (issue #1496).
                ("clear_dashboard_filter", "clearDashboardFilter", vec![]),
                ("open_deck", "openDeck", vec!["deck", "overview"]),
                // No screens: callable everywhere. `close` is here because the
                // voice surface's own overlay can be up on any of the three and
                // `screens` cannot express "an overlay is open"; the precedence
                // between that overlay and an agent pane is decided at dispatch.
                ("close", "closeTopmost", vec![]),
                ("open_settings", "openSettings", vec!["deck", "overview"]),
                (
                    "open_substrate_settings",
                    "openSubstrateSettings",
                    vec!["deck", "overview"]
                ),
                (
                    "test_substrate_connection",
                    "testSubstrateConnection",
                    vec!["deck", "overview"]
                ),
                ("add_daemon", "addDaemon", vec!["deck", "overview"]),
                (
                    "add_deck_with_agent",
                    "addDeckWithAgent",
                    vec!["deck", "overview"]
                ),
                ("show_host_metrics", "showHostMetrics", vec!["overview"]),
                (
                    "show_dashboard_counters",
                    "showDashboardCounters",
                    vec!["overview"]
                ),
                (
                    "show_interrupted_work",
                    "showInterruptedWork",
                    vec!["overview"]
                ),
                (
                    "reclaim_interrupted",
                    "reclaimInterrupted",
                    vec!["overview"]
                ),
                (
                    "dismiss_interrupted",
                    "dismissInterrupted",
                    vec!["overview"]
                ),
                (
                    "dismiss_all_interrupted",
                    "dismissAllInterrupted",
                    vec!["overview"]
                ),
                (
                    "show_interrupted_details",
                    "showInterruptedDetails",
                    vec!["overview"]
                ),
                (
                    "show_interrupted_reports",
                    "showInterruptedReports",
                    vec!["overview"]
                ),
                (
                    "next_interrupted_reports",
                    "nextInterruptedReports",
                    vec!["overview"]
                ),
                (
                    "previous_interrupted_reports",
                    "previousInterruptedReports",
                    vec!["overview"]
                ),
                (
                    "restore_interrupted",
                    "askRestoreInterrupted",
                    vec!["overview"]
                ),
                ("send_saved_task", "sendSavedTask", vec!["overview"]),
                ("switch_deck", "switchDeck", vec!["deck", "overview"]),
                // No screens: see the row's own comment — stopping must never
                // be unavailable.
                ("voice_off", "stopVoice", vec![]),
                ("list_commands", "showVoiceCommands", vec![]),
                // `agent` and nothing else: the dictation pair's whole
                // targeting rule is "the pane the user is looking at", so with
                // no pane open there is no one agent to mean.
                ("dictate_to_agent", "dictateToAgent", vec!["agent"]),
                ("dictation_on", "startDictation", vec!["agent"]),
                ("dictation_off", "stopDictation", vec!["agent"]),
                ("submit_prompt", "submitAgentPrompt", vec!["agent"]),
                // PRD #1541's typing-mode prompt commands, dispatched only by
                // the dictation mode's local intercept.
                ("interrupt_agent", "interruptAgent", vec!["agent"]),
                ("clear_prompt", "clearAgentPrompt", vec!["agent"]),
                ("scratch_that", "scratchLastDictation", vec!["agent"]),
                // PRD #1497's reading pair targets the pane on screen, and
                // `hush_reading` is callable everywhere: speech can outlive its pane.
                ("reading_on", "startReading", vec![]),
                ("reading_off", "stopReading", vec![]),
                ("hush_reading", "quietSpeech", vec![]),
                // `overview` alone: the dialog lives there (PRD #1223).
                ("open_new_agent", "openNewAgent", vec!["overview"]),
                // The directory browser inside that dialog — `overview`, plus
                // a `requires` the next test pins (PRD #1223).
                ("open_dir", "openDirectory", vec!["overview"]),
                ("go_to_parent", "goToParentDirectory", vec!["overview"]),
                ("use_this_directory", "useThisDirectory", vec!["overview"]),
                // The browser's Filter box (PR #1451 round 3, change 5).
                ("filter_directories", "filterDirectories", vec!["overview"]),
                (
                    "clear_directory_filter",
                    "clearDirectoryFilter",
                    vec!["overview"]
                ),
                // Turning the page of a list shown a page at a time while
                // voice is on (PR #1451 round 3, change 4).
                ("next_page", "nextPage", vec!["deck", "overview"]),
                ("previous_page", "previousPage", vec!["deck", "overview"]),
                // Scrolling the agent dashboard, which no longer pages (issue
                // #1492) — `overview`, plus `requires = ["new_agent_dialog_closed"]`.
                // PRD #1401: and the page of a pull request open in the app.
                // Issue #1673: and an open agent's pane.
                (
                    "scroll_down",
                    "scrollDown",
                    vec!["overview", "agent", "pull_request"]
                ),
                (
                    "scroll_up",
                    "scrollUp",
                    vec!["overview", "agent", "pull_request"]
                ),
                (
                    "scroll_to_top",
                    "scrollToTop",
                    vec!["overview", "agent", "pull_request"]
                ),
                (
                    "scroll_to_bottom",
                    "scrollToBottom",
                    vec!["overview", "agent", "pull_request"]
                ),
                // PRD #1401 — an agent's pull request in the app's own browser.
                ("open_pr", "openPullRequest", vec!["overview", "agent"]),
                (
                    "open_pr_in_browser",
                    "openPullRequestInBrowser",
                    vec!["pull_request"]
                ),
                // The rest of the New agent form — `overview`, plus
                // `requires = ["new_agent_form"]` (PRD #1223).
                ("choose_mode", "chooseNewAgentMode", vec!["overview"]),
                ("choose_agent_type", "chooseNewAgentType", vec!["overview"]),
                ("name_new_agent", "nameNewAgent", vec!["overview"]),
                // The Command field (PR #1451 round 4, decision D8).
                (
                    "set_new_agent_command",
                    "setNewAgentCommand",
                    vec!["overview"]
                ),
                // The deck field once the dialog is open (#1263) — `overview`,
                // plus `requires = ["new_agent_dialog"]`.
                ("choose_deck", "chooseNewAgentDeck", vec!["overview"]),
                // The dialog's own start — no confirmation since PRD #802 D5's
                // start half was revisited (PRD #1223, 2026-09-23).
                ("start_new_agent", "startNewAgent", vec!["overview"]),
                // The dialog's Discard (#1247): the one close that keeps no draft.
                ("discard_new_agent", "discardNewAgent", vec!["overview"]),
                // PRD #2662 M2: the Run in row, shown while Substrate is offered.
                (
                    "run_new_agent_in_substrate",
                    "runNewAgentInSubstrate",
                    vec!["overview"],
                ),
                (
                    "run_new_agent_locally",
                    "runNewAgentLocally",
                    vec!["overview"]
                ),
                (
                    "approve_project_commands",
                    "approveProjectCommands",
                    vec!["deck", "overview", "agent", "pull_request"],
                ),
                // PRD #1886: the stop-deck question's two answers, on every
                // screen it opens over.
                (
                    "keep_deck_stop_to_me",
                    "keepDeckStopToMe",
                    vec!["deck", "overview", "agent", "pull_request"],
                ),
                (
                    "let_agents_stop_deck",
                    "letAgentsStopDeck",
                    vec!["deck", "overview", "agent", "pull_request"],
                ),
                // Issue #2511: the "approval waiting" marker's click.
                (
                    "show_approval_request",
                    "showApprovalRequest",
                    vec!["deck", "overview", "agent", "pull_request"],
                ),
                // PRD #2174: the star reminder's three buttons, on every
                // screen the app opens on.
                ("star_repo", "starRepo", vec!["deck", "overview", "agent"]),
                (
                    "remind_star_later",
                    "remindStarLater",
                    vec!["deck", "overview", "agent"]
                ),
                (
                    "dismiss_star_prompt",
                    "dismissStarPrompt",
                    vec!["deck", "overview", "agent"]
                ),
                // PRD #211: the Antigravity notice's two rows, on the star
                // reminder's screens (its Later is `close`).
                (
                    "open_antigravity_issues",
                    "openAntigravityIssues",
                    vec!["deck", "overview", "agent"]
                ),
                (
                    "dismiss_antigravity_notice",
                    "dismissAntigravityNotice",
                    vec!["deck", "overview", "agent"]
                ),
                // PRD #802 D5's set: each only opens a confirmation.
                ("stop_agent", "confirmStopAgent", vec!["overview", "agent"]),
                (
                    "generate_config",
                    "confirmGenerateConfig",
                    vec!["overview", "agent"]
                ),
                (
                    "close_orchestration",
                    "confirmCloseOrchestration",
                    vec!["overview"]
                ),
                // Issue #2148: Retry and Cancel on a deck message, on the
                // Daemons screen. Each only opens a confirmation.
                (
                    "retry_inbox_message",
                    "confirmRetryInboxMessage",
                    vec!["deck"]
                ),
                (
                    "cancel_inbox_message",
                    "confirmCancelInboxMessage",
                    vec!["deck"]
                ), // PRD #2374: the agent cards, on the dashboard and, since PR #2491, the agent pane.
                ("set_overview_mode", "setOverviewMode", vec!["overview"]),
                // PRD #2557: the Fleet view's Refresh and its buttons.
                ("refresh_fleet_view", "refreshFleetView", vec!["overview"]),
                ("press_fleet_control", "pressFleetControl", vec!["overview"]),
                (
                    "send_fleet_control_again",
                    "sendFleetControlAgain",
                    vec!["overview"]
                ),
                (
                    "press_fleet_control_again",
                    "pressFleetControlAgain",
                    vec!["overview"]
                ),
                (
                    "dismiss_fleet_uncertain",
                    "dismissFleetUncertain",
                    vec!["overview"]
                ),
                ("pick_fleet_choice", "pickFleetChoice", vec!["overview"]),
                ("unpick_fleet_choice", "unpickFleetChoice", vec!["overview"]),
                ("clear_fleet_choice", "clearFleetChoice", vec!["overview"]),
                // Issue #2616: the Fleet view's message field, references and Items.
                (
                    "message_fleet_dispatcher",
                    "messageFleetDispatcher",
                    vec!["overview"]
                ),
                (
                    "restore_fleet_message",
                    "restoreFleetMessage",
                    vec!["overview"]
                ),
                (
                    "dismiss_fleet_message_warning",
                    "dismissFleetMessageWarning",
                    vec!["overview"]
                ),
                ("cancel_fleet_press", "cancelFleetPress", vec!["overview"]),
                (
                    "check_fleet_message_again",
                    "checkFleetMessageAgain",
                    vec!["overview"]
                ),
                (
                    "send_fleet_message_again",
                    "sendFleetMessageAgain",
                    vec!["overview"]
                ),
                (
                    "open_fleet_reference",
                    "openFleetReference",
                    vec!["overview"]
                ),
                ("toggle_fleet_item", "toggleFleetItem", vec!["overview"]),
                (
                    "show_agent_card",
                    "showAgentCard",
                    vec!["overview", "agent"]
                ),
                ("next_agent_card", "nextAgentCard", vec!["agent"]),
                ("previous_agent_card", "previousAgentCard", vec!["agent"]),
                (
                    "next_needs_you_card",
                    "nextNeedsYouCard",
                    vec!["overview", "agent"]
                ),
                (
                    "filter_needs_you_cards",
                    "toggleNeedsYouFilter",
                    vec!["overview"]
                ),
                ("show_card_tab", "showCardTab", vec!["agent"]),
                ("show_terminal_tab", "showTerminalTab", vec!["agent"]),
                ("open_card_tree", "openCardTree", vec!["overview"]),
                ("close_card_tree", "closeCardTree", vec!["overview"]),
                (
                    "open_card_pull_request",
                    "openCardPullRequest",
                    vec!["overview"]
                ),
                ("open_card_issue", "openCardIssue", vec!["overview"]),
                (
                    "run_card_action",
                    "runCardAction",
                    vec!["overview", "agent"]
                ),
                (
                    "cancel_card_press",
                    "cancelCardPress",
                    vec!["overview", "agent"]
                ),
                (
                    "run_card_action_batch",
                    "runCardActionBatch",
                    vec!["overview"]
                ),
                ("select_agent_card", "selectAgentCard", vec!["overview"]),
                ("unselect_agent_card", "unselectAgentCard", vec!["overview"]),
                (
                    "clear_card_selection",
                    "clearCardSelection",
                    vec!["overview"]
                ),
                (
                    "run_card_action_on_selection",
                    "runSelectionBatch",
                    vec!["overview"]
                ),
                (
                    "open_card_actions_editor",
                    "openCardActionsEditor",
                    vec!["overview", "agent"]
                ),
                (
                    "add_card_action",
                    "addCardAction",
                    vec!["overview", "agent"]
                ),
                (
                    "edit_card_action",
                    "editCardAction",
                    vec!["overview", "agent"]
                ),
                (
                    "remove_card_action",
                    "removeCardAction",
                    vec!["overview", "agent"]
                ),
                (
                    "refresh_card_actions",
                    "refreshCardActions",
                    vec!["overview", "agent"]
                ),
                (
                    "choose_card_action_icon",
                    "chooseCardActionIcon",
                    vec!["overview", "agent"]
                ),
                (
                    "ask_before_sending_card_action",
                    "askBeforeSendingCardAction",
                    vec!["overview", "agent"]
                ),
                (
                    "send_card_action_without_asking",
                    "sendCardActionWithoutAsking",
                    vec!["overview", "agent"]
                ),
                (
                    "offer_card_action_on_every_card",
                    "offerCardActionOnEveryCard",
                    vec!["overview", "agent"]
                ),
                (
                    "offer_card_action_when_agents_choose",
                    "offerCardActionWhenAgentsChoose",
                    vec!["overview", "agent"]
                ),
                (
                    "show_card_action_on_the_card",
                    "showCardActionOnCard",
                    vec!["overview", "agent"]
                ),
                (
                    "show_card_action_only_in_the_card_tab",
                    "showCardActionOnlyInCardTab",
                    vec!["overview", "agent"]
                ),
            ]
        );
    }

    /// Scenario: Load the shipped voice command table and ask how to generate or update config for an agent. Both phrases describe the same command on the overview and agent screens, resolve an agent reference, and only open the shared confirmation.
    #[test]
    fn voice_table_config_gen_003_generation_is_agent_targeted_and_only_asks() {
        let row = super::table()
            .row("generate_config")
            .expect("generate config must be a shipped voice command");
        assert_eq!(row.invoke, "confirmGenerateConfig");
        assert_eq!(row.screens, vec![Screen::Overview, Screen::Agent]);
        assert_eq!(row.requires, vec![Requirement::NewAgentDialogClosed]);
        assert_eq!(
            row.params,
            vec![ParamSpec {
                name: "agent".into(),
                kind: ParamKind::AgentRef,
                optional: false
            }]
        );
        assert!(row.try_saying.contains("generate config"));
        assert!(
            row.description.contains("update config"),
            "the shipped command must teach the update config synonym"
        );
        assert!(
            row.report.contains("nothing has"),
            "opening confirmation must not claim delivery"
        );
    }

    #[test]
    fn voice_table_embedded_table_has_at_least_three_rows_and_one_param() {
        // PRD #802 M6: at least three rows, because a one-command vocabulary
        // makes the model map everything to it and tests neither disambiguation
        // nor the no-match path.
        let table = super::table();
        assert!(table.rows().len() >= 3, "got {} rows", table.rows().len());
        let open_agent = table.row("open_agent").expect("open_agent is in the table");
        assert_eq!(
            open_agent.params,
            vec![ParamSpec {
                name: "agent".to_string(),
                kind: ParamKind::AgentRef,
                optional: false,
            }]
        );
    }

    #[test]
    fn voice_table_embedded_hints_are_sentence_fragments() {
        // They are rendered INTO a sentence, so a leading capital or a trailing
        // period would produce "Not here — Opening an agent works.."
        for row in super::table().rows() {
            let hint = &row.unavailable_hint;
            assert!(
                !hint.ends_with('.'),
                "`{}`'s hint ends with a period",
                row.id
            );
            assert!(
                hint.starts_with(|c: char| !c.is_uppercase()),
                "`{}`'s hint starts with a capital",
                row.id
            );
        }
    }

    /// PRD #1223: the refusal of an ungrounded pick reads `asks_to` into
    /// "nothing in that asks to …", so each is a lower-case verb phrase with no
    /// period and no id in it — and every row's suggestion is its own.
    #[test]
    fn voice_table_embedded_asks_to_are_fragments_in_the_users_words() {
        for row in super::table().rows() {
            let asks_to = &row.asks_to;
            assert!(!asks_to.ends_with('.'), "`{}`'s asks_to", row.id);
            assert!(
                asks_to.starts_with(|c: char| c.is_lowercase()),
                "`{}`'s asks_to starts with a capital",
                row.id
            );
            assert!(!row.try_saying.ends_with('.'), "`{}`'s try_saying", row.id);
        }
    }

    #[test]
    fn voice_table_rejects_an_id_shaped_asks_to() {
        let source = one_row().replace("asks_to = \"open an agent\"", "asks_to = \"open_agent\"");
        assert_eq!(
            CommandTable::parse(&source).expect_err("refused"),
            TableError::InternalAsksTo {
                id: "open_agent".to_string(),
                asks_to: "open_agent".to_string(),
            }
        );
    }

    /// A suggestion is held to what a report is held to — a placeholder names
    /// a REQUIRED param — and to one thing more: its own row must accept it.
    #[test]
    fn voice_table_rejects_a_try_saying_the_row_would_not_accept() {
        let with = |try_saying: &str| {
            one_row().replace(
                "try_saying = \"open {agent}\"",
                &format!("try_saying = \"{try_saying}\""),
            )
        };
        assert!(CommandTable::parse(&with("open the tester")).is_ok());
        assert!(CommandTable::parse(&with("OPEN {agent}")).is_ok());
        assert_eq!(
            CommandTable::parse(&with("open {pane}")).expect_err("refused"),
            TableError::TrySayingPlaceholder {
                id: "open_agent".to_string(),
                placeholder: "pane".to_string(),
            }
        );
        assert!(matches!(
            CommandTable::parse(&with("open {agent")).expect_err("refused"),
            TableError::MalformedReport {
                column: "try_saying",
                ..
            }
        ));
        // An optional param may not be interpolated either.
        let optional = with("open {agent}")
            .replace(
                "kind = \"agent_ref\"",
                "kind = \"agent_ref\"\noptional = true",
            )
            .replace("report = \"Opening {agent}.\"", "report = \"Opening.\"");
        assert_eq!(
            CommandTable::parse(&optional).expect_err("refused"),
            TableError::TrySayingPlaceholder {
                id: "open_agent".to_string(),
                placeholder: "agent".to_string(),
            }
        );
    }

    #[test]
    fn voice_table_parses_a_minimal_row() {
        let table = CommandTable::parse(&one_row()).expect("parses");
        assert_eq!(table.rows().len(), 1);
        let row = &table.rows()[0];
        assert_eq!(row.id, "open_agent");
        assert_eq!(row.invoke, "openAgent");
        assert_eq!(row.screens, vec![Screen::Deck]);
        assert_eq!(row.params.len(), 1);
    }

    #[test]
    fn voice_table_rejects_malformed_toml() {
        let error = CommandTable::parse("[[commands]\nid = \"x\"").expect_err("refused");
        assert!(
            matches!(error, TableError::Malformed { .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn voice_table_rejects_a_wrongly_typed_value() {
        let source = one_row().replace("screens = [\"deck\"]", "screens = \"deck\"");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert!(
            matches!(error, TableError::Malformed { .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn voice_table_rejects_an_unknown_column() {
        // `deny_unknown_fields` on the raw shape: a typo'd column name is a
        // column nothing reads, which is the silent failure this refuses.
        let source = format!("{}\n", one_row().replace("screens =", "screen ="));
        let error = CommandTable::parse(&source).expect_err("refused");
        assert!(
            matches!(error, TableError::Malformed { .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn voice_table_rejects_a_row_with_no_id() {
        let source = one_row().replace("id = \"open_agent\"\n", "");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(error, TableError::MissingId { index: 0 });
    }

    #[test]
    fn voice_table_rejects_the_reserved_none_id() {
        let source = one_row().replace("id = \"open_agent\"", "id = \"none\"");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::ReservedId {
                id: "none".to_string()
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_duplicate_id() {
        let source = format!("{}\n{}", one_row(), one_row());
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::DuplicateId {
                id: "open_agent".to_string()
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_missing_invoke() {
        let source = one_row().replace("invoke = \"openAgent\"\n", "");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::MissingInvoke {
                id: "open_agent".to_string()
            }
        );
        assert!(error.to_string().contains("nothing could dispatch it"));
    }

    #[test]
    fn voice_table_rejects_an_empty_invoke() {
        let source = one_row().replace("invoke = \"openAgent\"", "invoke = \"   \"");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::MissingInvoke {
                id: "open_agent".to_string()
            }
        );
    }

    #[test]
    fn voice_table_rejects_each_missing_required_column() {
        for (line, field) in [
            ("description = \"Open one agent.\"\n", "description"),
            (
                "unavailable_hint = \"it works from the deck\"\n",
                "unavailable_hint",
            ),
            ("report = \"Opening {agent}.\"\n", "report"),
            ("asks_to = \"open an agent\"\n", "asks_to"),
            ("try_saying = \"open {agent}\"\n", "try_saying"),
        ] {
            let source = one_row().replace(line, "");
            let error = CommandTable::parse(&source).expect_err("refused");
            assert_eq!(
                error,
                TableError::MissingField {
                    id: "open_agent".to_string(),
                    field,
                }
            );
        }
    }

    #[test]
    fn voice_table_rejects_an_unknown_screen() {
        let source =
            one_row().replace("screens = [\"deck\"]", "screens = [\"deck\", \"settings\"]");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::UnknownScreen {
                id: "open_agent".to_string(),
                screen: "settings".to_string(),
            }
        );
        assert!(error.to_string().contains("`deck`, `overview`, `agent`"));
    }

    #[test]
    fn voice_table_rejects_an_unknown_param_kind() {
        // `deck_ref` used to be this fixture, back when the set was two; it is
        // a real kind now (PRD #1223), so the negative case is one no resolver
        // will ever claim.
        let source = one_row().replace("kind = \"agent_ref\"", "kind = \"project_ref\"");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::UnknownParamKind {
                id: "open_agent".to_string(),
                param: "agent".to_string(),
                kind: "project_ref".to_string(),
            }
        );
        let message = error.to_string();
        assert!(
            message.contains(
                "`agent_ref`, `deck_ref`, `dir_ref`, `mode_ref`, `agent_type_ref`, `orchestration_ref`, `spoken_prefix`, `filter_text`, `command_text`"
            ),
            "{message}"
        );
    }

    #[test]
    fn voice_table_open_new_agent_takes_one_optional_deck_ref() {
        // PRD #1223: the first row with a `deck_ref`, and the first optional
        // param. Pinned by value because both halves are load-bearing — a
        // required `deck` would refuse the bare "new agent", and an
        // `agent_ref` would resolve the deck's name against the wrong list.
        let row = super::table()
            .row("open_new_agent")
            .expect("open_new_agent is in the table");
        assert_eq!(row.invoke, "openNewAgent");
        assert_eq!(row.screens, vec![Screen::Overview]);
        assert_eq!(
            row.params,
            vec![ParamSpec {
                name: "deck".to_string(),
                kind: ParamKind::DeckRef,
                optional: true,
            }]
        );
        assert_eq!(row.report, "Opening the New agent dialog.");
    }

    #[test]
    fn voice_table_params_are_required_unless_marked_optional() {
        let required = CommandTable::parse(&one_row()).expect("parses");
        assert!(!required.rows()[0].params[0].optional);

        let source = one_row()
            .replace("report = \"Opening {agent}.\"", "report = \"Opening.\"")
            .replace("try_saying = \"open {agent}\"", "try_saying = \"open\"")
            .replace(
                "kind = \"agent_ref\"",
                "kind = \"deck_ref\"\noptional = true",
            );
        let optional = CommandTable::parse(&source).expect("parses");
        assert_eq!(
            optional.rows()[0].params[0],
            ParamSpec {
                name: "agent".to_string(),
                kind: ParamKind::DeckRef,
                optional: true,
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_report_placeholder_naming_an_optional_param() {
        // With nothing supplied there is nothing to interpolate, so the
        // sentence would reach the user as a literal `{agent}`.
        let source = one_row().replace(
            "kind = \"agent_ref\"",
            "kind = \"agent_ref\"\noptional = true",
        );
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::OptionalPlaceholder {
                id: "open_agent".to_string(),
                placeholder: "agent".to_string(),
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_param_with_no_name() {
        let source = one_row().replace("name = \"agent\"\n", "");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::MissingParamName {
                id: "open_agent".to_string(),
                index: 0,
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_param_with_no_kind() {
        // `kind` is the last line of the fixture, so it carries no newline.
        let source = one_row().replace("kind = \"agent_ref\"", "");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::UnknownParamKind {
                id: "open_agent".to_string(),
                param: "agent".to_string(),
                kind: String::new(),
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_duplicate_param() {
        let source = format!(
            "{}\n\n[[commands.params]]\nname = \"agent\"\nkind = \"agent_ref\"",
            one_row()
        );
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::DuplicateParam {
                id: "open_agent".to_string(),
                param: "agent".to_string(),
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_report_placeholder_that_names_no_param() {
        let source = one_row().replace(
            "report = \"Opening {agent}.\"",
            "report = \"Opening {pane}.\"",
        );
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::UnknownPlaceholder {
                id: "open_agent".to_string(),
                placeholder: "pane".to_string(),
            }
        );
    }

    #[test]
    fn voice_table_rejects_an_unclosed_report_placeholder() {
        let source = one_row().replace(
            "report = \"Opening {agent}.\"",
            "report = \"Opening {agent.\"",
        );
        let error = CommandTable::parse(&source).expect_err("refused");
        assert!(
            matches!(error, TableError::MalformedReport { .. }),
            "got {error:?}"
        );
    }

    #[test]
    fn voice_table_rejects_an_empty_report_placeholder() {
        let source = one_row().replace("report = \"Opening {agent}.\"", "report = \"Opening {}.\"");
        let error = CommandTable::parse(&source).expect_err("refused");
        assert!(
            matches!(error, TableError::MalformedReport { .. }),
            "got {error:?}"
        );
    }

    // -- the meaning check's columns (PRD #1733) ---------------------------

    /// Scenario: a row that names no `meaning` is read with the reversible
    /// check — checked, never exempt by omission — and each declared meaning
    /// parses to its own reading.
    #[test]
    fn voice_table_reads_a_row_by_meaning_unless_it_says_otherwise() {
        let without = one_row().replace("meaning = \"asks\"\n", "");
        let table = CommandTable::parse(&without).expect("parses");
        assert_eq!(table.rows()[0].meaning, Meaning::Asks);
        for (declared, meaning) in [
            ("asks", Meaning::Asks),
            ("whole", Meaning::Whole),
            ("write", Meaning::Write),
        ] {
            let source =
                one_row().replace("meaning = \"asks\"", &format!("meaning = \"{declared}\""));
            let table = CommandTable::parse(&source).expect("parses");
            assert_eq!(table.rows()[0].meaning, meaning, "{declared}");
        }
        let error =
            CommandTable::parse(&one_row().replace("\"asks\"", "\"heard\"")).expect_err("refused");
        assert_eq!(
            error,
            TableError::UnknownMeaning {
                id: "open_agent".to_string(),
                meaning: "heard".to_string(),
            }
        );
    }

    #[test]
    fn voice_table_rejects_a_row_both_checked_and_exempt() {
        let source = one_row().replace(
            "meaning = \"asks\"",
            "meaning = \"asks\"\nungrounded = \"because\"",
        );
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::ConflictingGrounding {
                id: "open_agent".to_string()
            }
        );
        let blank = one_row().replace("meaning = \"asks\"", "ungrounded = \"  \"");
        assert_eq!(
            CommandTable::parse(&blank).expect_err("refused"),
            TableError::MissingGrounding {
                id: "open_agent".to_string()
            }
        );
    }

    /// Scenario: `action_words`, `must_name` and `must_not_say` hold only words of the row's
    /// own id or description, and never an empty list.
    #[test]
    fn voice_table_rejects_a_word_not_in_the_rows_own_words() {
        // "Open one agent." is the description, so `open agent` (the id's
        // words) and `one agent` are its own; `send` and `agent one` are not.
        for column in ["action_words", "must_name", "must_not_say"] {
            for good in ["open", "one agent", "open agent", "OPEN"] {
                let source = one_row().replace(
                    "meaning = \"asks\"",
                    &format!("meaning = \"asks\"\n{column} = [\"{good}\"]"),
                );
                assert!(CommandTable::parse(&source).is_ok(), "{column} {good}");
            }
            for foreign in ["send", "agent one", "", "  "] {
                let source = one_row().replace(
                    "meaning = \"asks\"",
                    &format!("meaning = \"asks\"\n{column} = [\"{foreign}\"]"),
                );
                assert_eq!(
                    CommandTable::parse(&source).expect_err("refused"),
                    TableError::ForeignWord {
                        id: "open_agent".to_string(),
                        column: match column {
                            "must_name" => "must_name",
                            "must_not_say" => "must_not_say",
                            _ => "action_words",
                        },
                        phrase: foreign.to_string()
                    },
                    "{column} {foreign:?}"
                );
            }
            let empty = one_row().replace(
                "meaning = \"asks\"",
                &format!("meaning = \"asks\"\n{column} = []"),
            );
            assert!(
                matches!(
                    CommandTable::parse(&empty),
                    Err(TableError::ForeignWord { .. })
                ),
                "{column}"
            );
        }
    }

    #[test]
    fn voice_table_accepts_an_exempt_row_with_its_reason() {
        let source = one_row().replace(
            "meaning = \"asks\"",
            "ungrounded = \"a reason someone can disagree with\"",
        );
        let table = CommandTable::parse(&source).expect("parses");
        assert_eq!(
            table.rows()[0].meaning,
            Meaning::Exempt("a reason someone can disagree with".to_string())
        );
        assert_eq!(table.rows()[0].meaning_for(None, None), None);
    }

    /// Every shipped row is held to the meaning check, and the set of rows
    /// exempt from that is pinned — empty today — so an exemption is a
    /// decision someone makes in review rather than an omission.
    #[test]
    fn voice_table_no_row_is_exempt_from_action_grounding() {
        let exempt: Vec<&str> = super::table()
            .rows()
            .iter()
            .filter(|row| matches!(row.meaning, Meaning::Exempt(_)))
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(exempt, Vec::<&str>::new());
    }

    /// The rows whose WHOLE sentence must be the request (PRD #1223, closing
    /// audit G1, asked of meaning since PRD #1733), pinned: the rows whose
    /// action cannot be taken back or changes how every later utterance is
    /// treated. Adding one refuses every sentence that asks for it and says
    /// anything else, so it is a decision for review, not a default.
    #[test]
    fn voice_table_whole_utterance_rows_are_the_deliberate_set() {
        let whole: Vec<&str> = super::table()
            .rows()
            .iter()
            .filter(|row| row.meaning == Meaning::Whole)
            .map(|row| row.id.as_str())
            .collect();
        // `discard_new_agent` (#1247) for `submit_prompt`'s reason: it cannot
        // be taken back. The dictation mode's pair (PRD #1260) because a
        // switch changes how every later utterance is treated. PRD #1541's
        // three prompt commands because they act on an agent's turn and its
        // prompt. PRD #1497's reading pair for the dictation pair's reason,
        // and `hush_reading` because a request in passing must not cut the
        // app off.
        assert_eq!(
            whole,
            vec![
                "dictation_on",
                "dictation_off",
                "submit_prompt",
                "interrupt_agent",
                "clear_prompt",
                "scratch_that",
                "reading_on",
                "reading_off",
                "hush_reading",
                "discard_new_agent"
            ]
        );
        // And the one row read as a write: the request, then the words.
        let write: Vec<&str> = super::table()
            .rows()
            .iter()
            .filter(|row| row.meaning == Meaning::Write)
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(write, vec!["dictate_to_agent"]);
    }

    /// The rows read more strictly in a declared context (PRD #1223, closing
    /// audit H1), pinned with the context: `open_deck` and `close`, over the
    /// New agent dialog — the two rows whose dispatch unmounts it — and
    /// nothing else.
    #[test]
    fn voice_table_context_grounded_rows_are_the_deliberate_set() {
        let contextual: Vec<(&str, Requirement)> = super::table()
            .rows()
            .iter()
            .filter_map(|row| row.whole_while.map(|requires| (row.id.as_str(), requires)))
            .collect();
        assert_eq!(
            contextual,
            vec![
                ("open_deck", Requirement::NewAgentDialog),
                ("close", Requirement::NewAgentDialog),
            ]
        );
        let close = super::table().row("close").expect("row");
        let dialog = VoiceNewAgent { form: None };
        assert_eq!(
            close.meaning_for(None, Some(&dialog)),
            Some((
                super::super::meaning::Strictness::Whole,
                Some(Requirement::NewAgentDialog)
            ))
        );
        assert_eq!(
            close.meaning_for(None, None),
            Some((super::super::meaning::Strictness::Asks, None))
        );
    }

    #[test]
    fn voice_table_parses_a_context_strictness() {
        let with = |column: &str| one_row().replace("meaning = \"asks\"", column);
        let table = CommandTable::parse(&with(
            "meaning = \"asks\"\nwhole_while = \"new_agent_dialog\"",
        ))
        .expect("parses");
        let row = &table.rows()[0];
        assert_eq!(row.whole_while, Some(Requirement::NewAgentDialog));

        // A context on a row with nothing to make stricter.
        for base in [
            "meaning = \"whole\"",
            "meaning = \"write\"",
            "ungrounded = \"because\"",
        ] {
            let error = CommandTable::parse(&with(&format!(
                "{base}\nwhole_while = \"new_agent_dialog\""
            )))
            .expect_err("refused");
            assert_eq!(
                error,
                TableError::MisplacedWholeWhile {
                    id: "open_agent".to_string()
                },
                "{base}"
            );
        }
        // An unknown context.
        let error = CommandTable::parse(&with("whole_while = \"somewhere\"")).expect_err("refused");
        assert!(
            matches!(error, TableError::UnknownRequirement { ref requirement, .. } if requirement == "somewhere"),
            "{error:?}"
        );
    }

    /// Issue #1248: a context strictness is sound only where the webview's
    /// pending-answer staleness check (`sameNewAgentDeclaration`) would notice
    /// the context changing mid-flight. That check compares the dialog's and
    /// the form's presence and nothing else, so a context keyed on the
    /// directory listing is refused, while the three it does see still parse.
    #[test]
    fn voice_table_rejects_a_context_grounding_the_staleness_check_cannot_see() {
        let with = |requirement: &str| {
            one_row().replace(
                "meaning = \"asks\"",
                &format!("whole_while = \"{requirement}\""),
            )
        };
        for requirement in [Requirement::DirectoryListing, Requirement::ParentDirectory] {
            let error = CommandTable::parse(&with(requirement.as_str())).expect_err("refused");
            assert_eq!(
                error,
                TableError::UnrecheckedWholeWhile {
                    id: "open_agent".to_string(),
                    requirement,
                },
                "{requirement}"
            );
            assert!(
                error.to_string().contains(
                    "the contexts are `new_agent_form`, `new_agent_dialog`, `new_agent_dialog_closed`"
                ),
                "{error}"
            );
        }
        for requirement in [
            Requirement::NewAgentForm,
            Requirement::NewAgentDialog,
            Requirement::NewAgentDialogClosed,
        ] {
            let table = CommandTable::parse(&with(requirement.as_str()))
                .unwrap_or_else(|error| panic!("{requirement}: {error}"));
            assert_eq!(table.rows()[0].whole_while, Some(requirement));
        }
    }

    /// Scenario: the retired grounding columns are refused by name, so a row
    /// written against the old table cannot parse with its list silently
    /// ignored.
    #[test]
    fn voice_table_refuses_the_retired_word_list_columns() {
        for retired in [
            "heard_as = [\"open\"]",
            "heard_as_whole = [\"open\"]",
            "heard_as_also = [\"agent\"]",
            "heard_as_whole_while.new_agent_dialog = [\"open\"]",
        ] {
            let source = one_row().replace("meaning = \"asks\"", retired);
            assert!(
                matches!(
                    CommandTable::parse(&source),
                    Err(TableError::Malformed { .. })
                ),
                "{retired}"
            );
        }
    }

    #[test]
    fn voice_table_accepts_an_empty_table() {
        // Not a rejection: an empty table is a deck with no voice commands,
        // which the schema then renders as the escape alone.
        let table = CommandTable::parse("").expect("parses");
        assert!(table.is_empty());
    }

    #[test]
    fn voice_table_callable_on_reads_screens() {
        let table = CommandTable::parse(&one_row()).expect("parses");
        let row = &table.rows()[0];
        assert!(row.callable_on(Screen::Deck));
        assert!(!row.callable_on(Screen::Overview));
        assert!(!row.callable_on(Screen::Agent));
    }

    #[test]
    fn voice_table_absent_screens_is_callable_everywhere() {
        let source = one_row().replace("screens = [\"deck\"]\n", "");
        let table = CommandTable::parse(&source).expect("parses");
        let row = &table.rows()[0];
        assert!(row.screens.is_empty());
        for screen in Screen::ALL {
            assert!(row.callable_on(screen), "not callable on {screen}");
        }
    }

    #[test]
    fn voice_table_empty_screens_is_callable_everywhere() {
        let source = one_row().replace("screens = [\"deck\"]", "screens = []");
        let table = CommandTable::parse(&source).expect("parses");
        let row = &table.rows()[0];
        for screen in Screen::ALL {
            assert!(row.callable_on(screen), "not callable on {screen}");
        }
    }

    #[test]
    fn voice_table_each_shipped_row_is_callable_somewhere() {
        // A row callable nowhere is a row nothing can ever run, which no column
        // would report and no test would otherwise catch.
        for row in super::table().rows() {
            assert!(
                Screen::ALL.iter().any(|&screen| row.callable_on(screen)),
                "`{}` is callable nowhere",
                row.id
            );
        }
    }

    #[test]
    fn voice_table_rows_callable_everywhere_are_the_deliberate_set() {
        // This test used to be the second half of the one above, asserting that
        // EVERY row also had a screen it could not run on — "so its hint is
        // unreachable". That was true of a navigation-only table and stopped
        // being true the moment a row had to be callable everywhere: stopping
        // must never be unavailable, and neither must the phrase that lists
        // what can be said.
        //
        // The property is therefore pinned rather than asserted universally. A
        // row in this list carries an `unavailable_hint` nothing renders, which
        // is the cost of keeping that column unconditional — so the list is
        // short on purpose and a new entry in it is a decision someone made.
        let everywhere: Vec<&str> = super::table()
            .rows()
            .iter()
            .filter(|row| Screen::ALL.iter().all(|&screen| row.callable_on(screen)))
            .map(|row| row.id.as_str())
            .collect();
        // `reading_on` / `reading_off` (PRD #1497, decision 2 of 2026-10-09):
        // they flip the Settings switch, which is not tied to a pane.
        // `hush_reading` (D6): reading speaks on every screen, and "stop" or
        // "quiet" always works.
        assert_eq!(
            everywhere,
            vec![
                "clear_dashboard_filter",
                "close",
                "voice_off",
                "list_commands",
                "reading_on",
                "reading_off",
                "hush_reading",
                // Issue #2511: the "approval waiting" marker shows over every
                // screen, and the review it opens is answered where it opens.
                "approve_project_commands",
                // PRD #1886: the stop-deck question opens over every screen,
                // and its answers run only while it shows.
                "keep_deck_stop_to_me",
                "let_agents_stop_deck",
                "show_approval_request"
            ]
        );
        // And every OTHER row still has both cases, which is what keeps the
        // not-here sentence reachable for the rows that can produce it.
        for row in super::table().rows() {
            if everywhere.contains(&row.id.as_str()) {
                continue;
            }
            assert!(
                Screen::ALL.iter().any(|&screen| !row.callable_on(screen)),
                "`{}` is callable everywhere and is not in the pinned set",
                row.id
            );
        }
    }

    #[test]
    fn voice_table_the_go_back_claims_stay_scoped_to_the_bare_phrase() {
        // Two rows claim the phrase "go back" for their own screen, and each
        // scopes its claim to the BARE form with the word `bare`. That word is
        // what keeps `open-settings-deck-collision` — "go back to settings" on
        // the overview, where the answer is the NOT-callable `open_settings` —
        // out of the callability tie-break's reach, since `open_deck` is
        // callable there and claims the phrase (see `schema::TOOL_INSTRUCTIONS`).
        //
        // Pinned here rather than left to the phrase fixtures because no test
        // sends those to a model since issue #2138, and the live tests that
        // remain need a credential and run in no CI.
        for id in ["open_deck", "close"] {
            let row = super::table().row(id).expect("a shipped row");
            assert!(
                row.description.contains("\"go back\""),
                "`{id}` stopped claiming the phrase: {}",
                row.description
            );
            assert!(
                row.description.contains("bare \"go back\""),
                "`{id}` claims \"go back\" unscoped — the word `bare` is what keeps open-settings-deck-collision off the tie-break: {}",
                row.description
            );
        }
    }

    /// Scenario: load the shipped table and check which actions can be used
    /// from each screen, including deck switching from the two base screens.
    #[test]
    fn voice_table_callable_per_screen_for_the_shipped_rows() {
        let table = super::table();
        // With nothing declared: the directory rows `requires` a listing, so
        // they are callable on no screen until the dialog shows one (PRD
        // #1223, `voice_table_directory_rows_are_gated_by_requires`).
        let callable = |screen: Screen| {
            table
                .rows()
                .iter()
                .filter(|row| row.callable(screen, None, None))
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>()
        };
        // The shared rail exposes Overview, Deck, and Settings from either
        // base screen, so the voice rows are callable from both.
        assert_eq!(
            callable(Screen::Deck),
            vec![
                "open_agent",
                "open_overview",
                "filter_dashboard",
                "clear_dashboard_filter",
                "open_deck",
                "close",
                "open_settings",
                "open_substrate_settings",
                "test_substrate_connection",
                "add_daemon",
                "add_deck_with_agent",
                "switch_deck",
                "voice_off",
                "list_commands",
                "reading_on",
                "reading_off",
                "hush_reading",
                "next_page",
                "previous_page",
                // PRD #1885: the review dialog's approve, where it opens (the
                // Runs screen); with none open the app says so.
                "approve_project_commands",
                // Issue #2511: the "approval waiting" marker's click.
                "show_approval_request",
                // PRD #2174: the star reminder's buttons; with none showing
                // the app says so.
                "star_repo",
                "remind_star_later",
                "dismiss_star_prompt",
                "open_antigravity_issues",
                "dismiss_antigravity_notice",
                // Issue #2148: Retry and Cancel on a deck message, where the
                // tiles list the messages. Each only opens a confirmation.
                "retry_inbox_message",
                "cancel_inbox_message"
            ]
        );
        assert_eq!(
            callable(Screen::Overview),
            vec![
                "open_agent",
                "open_overview",
                "filter_dashboard",
                "clear_dashboard_filter",
                "open_deck",
                "close",
                "open_settings",
                "open_substrate_settings",
                "test_substrate_connection",
                "add_daemon",
                "add_deck_with_agent",
                "show_host_metrics",
                "show_dashboard_counters",
                "show_interrupted_work",
                "reclaim_interrupted",
                "dismiss_interrupted",
                "dismiss_all_interrupted",
                "show_interrupted_details",
                "show_interrupted_reports",
                "next_interrupted_reports",
                "previous_interrupted_reports",
                "restore_interrupted",
                "send_saved_task",
                "switch_deck",
                "voice_off",
                "list_commands",
                "reading_on",
                "reading_off",
                "hush_reading",
                "open_new_agent",
                "next_page",
                "previous_page",
                // Scrolling the dashboard (issue #1492): met by no dialog declared.
                "scroll_down",
                "scroll_up",
                "scroll_to_top",
                "scroll_to_bottom",
                // PRD #1401: the pull request of the agent it names (or the only one).
                "open_pr",
                // PRD #1885: over the New agent dialog.
                "approve_project_commands",
                // Issue #2511: the "approval waiting" marker's click.
                "show_approval_request",
                // PRD #2174: the star reminder's buttons.
                "star_repo",
                "remind_star_later",
                "dismiss_star_prompt",
                "open_antigravity_issues",
                "dismiss_antigravity_notice",
                // PRD #802 D5's two stops: on the overview, where their
                // controls are. Each only opens a confirmation, and so does
                // PRD #2119's Generate config between them.
                "stop_agent",
                "generate_config",
                "close_orchestration",
                // PRD #2374: the agent cards, on the dashboard. PR #2491
                // decision 2026-11-25: moving between agents and the Card
                // panel are the agent pane's, below.
                "set_overview_mode",
                "refresh_fleet_view",
                "press_fleet_control",
                "send_fleet_control_again",
                "press_fleet_control_again",
                "dismiss_fleet_uncertain",
                "pick_fleet_choice",
                "unpick_fleet_choice",
                "clear_fleet_choice",
                "message_fleet_dispatcher",
                "restore_fleet_message",
                "dismiss_fleet_message_warning",
                "cancel_fleet_press",
                "check_fleet_message_again",
                "send_fleet_message_again",
                "open_fleet_reference",
                "toggle_fleet_item",
                "show_agent_card",
                "next_needs_you_card",
                "filter_needs_you_cards",
                "open_card_tree",
                "close_card_tree",
                "open_card_pull_request",
                "open_card_issue",
                "run_card_action",
                "cancel_card_press",
                "run_card_action_batch",
                "select_agent_card",
                "unselect_agent_card",
                "clear_card_selection",
                "run_card_action_on_selection",
                "open_card_actions_editor",
                "add_card_action",
                "edit_card_action",
                "remove_card_action",
                "refresh_card_actions",
                "choose_card_action_icon",
                "ask_before_sending_card_action",
                "send_card_action_without_asking",
                "offer_card_action_on_every_card",
                "offer_card_action_when_agents_choose",
                "show_card_action_on_the_card",
                "show_card_action_only_in_the_card_tab"
            ]
        );
        assert_eq!(
            callable(Screen::Agent),
            vec![
                "clear_dashboard_filter",
                "close",
                "voice_off",
                "list_commands",
                "dictate_to_agent",
                "dictation_on",
                "dictation_off",
                "submit_prompt",
                "interrupt_agent",
                "clear_prompt",
                "scratch_that",
                "reading_on",
                "reading_off",
                "hush_reading",
                // Issue #1673: the open pane's output, as PageUp / PageDown.
                "scroll_down",
                "scroll_up",
                "scroll_to_top",
                "scroll_to_bottom",
                // PRD #1401: the open pane's agent's pull request, or the named agent's.
                "open_pr",
                // Issue #2511: a review a deck asked for, opened over the pane
                // from the "approval waiting" marker, and the marker's click.
                "approve_project_commands",
                "show_approval_request",
                // PRD #2174: the star reminder's buttons, which the reminder
                // follows to the agent screen when the app opens on one.
                "star_repo",
                "remind_star_later",
                "dismiss_star_prompt",
                "open_antigravity_issues",
                "dismiss_antigravity_notice",
                // Issue #1402: ask to close the agent shown in the pane.
                "stop_agent",
                // PRD #2119: ask the pane's agent to generate the config.
                "generate_config",
                // PR #2491 decision 2026-11-25: the pane's Card tab (2026-11-26), the
                // moves between agents, another agent's card and its actions.
                "show_agent_card",
                "next_agent_card",
                "previous_agent_card",
                "next_needs_you_card",
                "show_card_tab",
                "show_terminal_tab",
                "run_card_action",
                "cancel_card_press",
                // PR #2491 review T1: the Card actions editor, which the Card
                // panel's Edit opens over the pane, and its form's rows.
                "open_card_actions_editor",
                "add_card_action",
                "edit_card_action",
                "remove_card_action",
                "refresh_card_actions",
                "choose_card_action_icon",
                "ask_before_sending_card_action",
                "send_card_action_without_asking",
                "offer_card_action_on_every_card",
                "offer_card_action_when_agents_choose",
                "show_card_action_on_the_card",
                "show_card_action_only_in_the_card_tab"
            ]
        );
        // PRD #1401 — over the pull request browser: the rows callable
        // everywhere, the four scrolls (of the page) and the hand-off, and
        // NOT the agent screen's — the browser covers the prompt they type in.
        assert_eq!(
            callable(Screen::PullRequest),
            vec![
                "clear_dashboard_filter",
                "close",
                "voice_off",
                "list_commands",
                "reading_on",
                "reading_off",
                "hush_reading",
                "scroll_down",
                "scroll_up",
                "scroll_to_top",
                "scroll_to_bottom",
                "open_pr_in_browser",
                // Issue #2511: the marker over the browser, and the review it
                // opens over it.
                "approve_project_commands",
                "show_approval_request"
            ]
        );
    }

    /// Scenario: load the shipped dashboard filter rows. Their prompts explain
    /// filtering a set versus opening one pane, and clearing is available from
    /// every screen so returning to the whole dashboard is always one step.
    #[test]
    fn voice_table_dashboard_filter_rows_describe_the_navigation_split() {
        let table = super::table();
        let filter = table
            .row("filter_dashboard")
            .expect("missing filter_dashboard voice command");
        let clear = table
            .row("clear_dashboard_filter")
            .expect("missing clear_dashboard_filter voice command");
        assert_eq!(filter.invoke, "filterDashboard");
        assert_eq!(clear.invoke, "clearDashboardFilter");
        for row in [filter, clear] {
            assert!(
                row.description.to_lowercase().contains("filter"),
                "{}: {}",
                row.id,
                row.description
            );
            assert_eq!(row.meaning, Meaning::Asks, "{}", row.id);
        }
        for screen in [Screen::Deck, Screen::Overview, Screen::Agent] {
            assert!(
                clear.callable(screen, None, None),
                "clear the filter must work on {screen:?}"
            );
        }
        assert!(filter.callable(Screen::Overview, None, None));
        assert!(
            filter.description.contains("open_agent"),
            "explain the distinction from one-agent navigation"
        );
        let overview = table.row("open_overview").expect("overview row");
        assert!(
            overview.description.contains("clear_dashboard_filter"),
            "explain which row owns show everything now"
        );
    }

    /// Scenario: each mode switch is an agent-pane-only command read as a
    /// whole-sentence request, whose phrases its description names. A word
    /// mentioned inside a prompt cannot switch the mode through the Commands
    /// path.
    #[test]
    fn voice_table_dictation_switch_rows_are_agent_only_and_whole_utterance_grounded() {
        let table = super::table();
        for (id, invoke, phrases) in [
            (
                "dictation_on",
                "startDictation",
                [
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
                ],
            ),
            (
                "dictation_off",
                "stopDictation",
                [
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
                ],
            ),
        ] {
            let row = table.row(id).unwrap_or_else(|| panic!("missing {id} row"));
            assert_eq!(row.invoke, invoke, "{id}");
            assert_eq!(row.screens, vec![Screen::Agent], "{id}");
            assert!(row.params.is_empty(), "{id} takes no params");
            assert_eq!(row.meaning, Meaning::Whole, "{id}");
            let description = row
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            for phrase in phrases {
                assert!(description.contains(phrase), "{id}: {phrase}");
            }
        }
    }

    #[test]
    fn voice_table_screen_round_trips_its_spelling() {
        for screen in Screen::ALL {
            assert_eq!(Screen::parse(screen.as_str()), Some(screen));
        }
        assert_eq!(Screen::parse("settings"), None);
        assert_eq!(Screen::parse("Deck"), None);
    }

    #[test]
    fn voice_table_param_kind_round_trips_its_spelling() {
        for kind in ParamKind::ALL {
            assert_eq!(ParamKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ParamKind::parse("deck_ref"), Some(ParamKind::DeckRef));
        assert_eq!(ParamKind::parse("dir_ref"), Some(ParamKind::DirRef));
        assert_eq!(ParamKind::parse("mode_ref"), Some(ParamKind::ModeRef));
        assert_eq!(
            ParamKind::parse("orchestration_ref"),
            Some(ParamKind::OrchestrationRef)
        );
        assert_eq!(
            ParamKind::parse("agent_type_ref"),
            Some(ParamKind::AgentTypeRef)
        );
        assert_eq!(ParamKind::parse("filter_text"), Some(ParamKind::FilterText));
        assert!(
            !ParamKind::FilterText.names_something_observed(),
            "filter text is the user's own words, not an observed name"
        );
        assert_eq!(
            ParamKind::parse("command_text"),
            Some(ParamKind::CommandText)
        );
        assert!(
            !ParamKind::CommandText.names_something_observed(),
            "a command is the user's own words, not an observed name"
        );
        assert_eq!(ParamKind::parse("agentRef"), None);
        assert_eq!(ParamKind::parse("deckRef"), None);
        assert_eq!(ParamKind::parse("dirRef"), None);
    }

    /// Scenario: load the deck-switch command and check that it names one
    /// required deck reference and is available exactly where the selector is clickable.
    #[test]
    fn voice_table_switch_deck_targets_a_required_deck_on_base_screens() {
        let row = super::table().row("switch_deck").expect("switch_deck row");
        assert_eq!(row.invoke, "switchDeck");
        // "Showing" remains true when the selected deck was already active.
        assert_eq!(row.report, "Showing {deck}.");
        assert_eq!(row.screens, vec![Screen::Deck, Screen::Overview]);
        assert_eq!(
            row.params,
            vec![ParamSpec {
                name: "deck".to_string(),
                kind: ParamKind::DeckRef,
                optional: false,
            }]
        );
        assert!(row.callable(Screen::Deck, None, None));
        assert!(row.callable(Screen::Overview, None, None));
        assert!(!row.callable(Screen::Agent, None, None));
    }

    #[test]
    fn voice_table_requirement_round_trips_its_spelling() {
        for requirement in Requirement::ALL {
            assert_eq!(Requirement::parse(requirement.as_str()), Some(requirement));
        }
        assert_eq!(
            Requirement::parse("directory_listing"),
            Some(Requirement::DirectoryListing)
        );
        assert_eq!(
            Requirement::parse("parent_directory"),
            Some(Requirement::ParentDirectory)
        );
        assert_eq!(
            Requirement::parse("new_agent_form"),
            Some(Requirement::NewAgentForm)
        );
        assert_eq!(
            Requirement::parse("new_agent_dialog"),
            Some(Requirement::NewAgentDialog)
        );
        assert_eq!(Requirement::parse("dialog_open"), None);
    }

    fn listing(has_parent: bool) -> VoiceDirectories {
        VoiceDirectories {
            deck_id: "deck-local".to_string(),
            path: "/home/dev".to_string(),
            has_parent,
            entries: Vec::new(),
            paging: None,
        }
    }

    /// PRD #1223: each directory row pinned by value — invoke, screens,
    /// requires, params, report. `requires` is the load-bearing half: without
    /// it a row would be callable on the overview with the dialog closed and
    /// dispatch into nothing.
    #[test]
    fn voice_table_directory_rows_are_pinned_by_value() {
        let table = super::table();
        let open_dir = table.row("open_dir").expect("open_dir is in the table");
        assert_eq!(open_dir.invoke, "openDirectory");
        assert_eq!(open_dir.screens, vec![Screen::Overview]);
        assert_eq!(open_dir.requires, vec![Requirement::DirectoryListing]);
        assert_eq!(
            open_dir.params,
            vec![ParamSpec {
                name: "dir".to_string(),
                kind: ParamKind::DirRef,
                optional: false,
            }]
        );
        assert_eq!(open_dir.report, "Opening {dir}.");

        let parent = table
            .row("go_to_parent")
            .expect("go_to_parent is in the table");
        assert_eq!(parent.invoke, "goToParentDirectory");
        assert_eq!(parent.screens, vec![Screen::Overview]);
        assert_eq!(parent.requires, vec![Requirement::ParentDirectory]);
        assert!(parent.params.is_empty());
        assert_eq!(parent.report, "Going up.");

        let confirm = table
            .row("use_this_directory")
            .expect("use_this_directory is in the table");
        assert_eq!(confirm.invoke, "useThisDirectory");
        assert_eq!(confirm.screens, vec![Screen::Overview]);
        assert_eq!(confirm.requires, vec![Requirement::DirectoryListing]);
        assert!(confirm.params.is_empty());
        assert_eq!(confirm.report, "Using this directory.");

        // PR #1451 round 3, change 5: the Filter box, set to text the model
        // takes from the user's words and the app holds against them.
        let filter = table
            .row("filter_directories")
            .expect("filter_directories is in the table");
        assert_eq!(filter.invoke, "filterDirectories");
        assert_eq!(filter.screens, vec![Screen::Overview]);
        assert_eq!(filter.requires, vec![Requirement::DirectoryListing]);
        assert_eq!(
            filter.params,
            vec![ParamSpec {
                name: "text".to_string(),
                kind: ParamKind::FilterText,
                optional: false,
            }]
        );
        assert_eq!(filter.report, "Filtering by \u{201c}{text}\u{201d}.");

        let clear = table
            .row("clear_directory_filter")
            .expect("clear_directory_filter is in the table");
        assert_eq!(clear.invoke, "clearDirectoryFilter");
        assert_eq!(clear.screens, vec![Screen::Overview]);
        assert_eq!(clear.requires, vec![Requirement::DirectoryListing]);
        assert!(clear.params.is_empty());
        assert_eq!(clear.report, "Filter cleared.");

        // The directory rows require the browser, and nothing else in the
        // table does.
        let needs_browser: Vec<&str> = table
            .rows()
            .iter()
            .filter(|row| {
                row.requires.iter().any(|requirement| {
                    matches!(
                        requirement,
                        Requirement::DirectoryListing | Requirement::ParentDirectory
                    )
                })
            })
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(
            needs_browser,
            vec![
                "open_dir",
                "go_to_parent",
                "use_this_directory",
                "filter_directories",
                "clear_directory_filter",
            ]
        );
    }

    fn form() -> VoiceNewAgent {
        VoiceNewAgent {
            form: Some(super::super::VoiceNewAgentForm {
                deck_id: "deck-local".to_string(),
                path: "/home/dev/code".to_string(),
                modes: Vec::new(),
                agent_types: Vec::new(),
                withheld_modes: Vec::new(),
                mode_paging: None,
            }),
        }
    }

    /// PRD #1223: the fill rows pinned by value — Mode, the agent and Name,
    /// and since PR #1451 round 4 (decision D8) Command, whose value is the
    /// user's own words held to the transcript
    /// (`voice_table_the_command_row_takes_only_the_users_words`).
    #[test]
    fn voice_table_form_rows_are_pinned_by_value() {
        let table = super::table();
        let pinned = |id: &str, invoke: &str, param: &str, kind: ParamKind, report: &str| {
            let row = table
                .row(id)
                .unwrap_or_else(|| panic!("{id} is in the table"));
            assert_eq!(row.invoke, invoke, "{id}");
            assert_eq!(row.screens, vec![Screen::Overview], "{id}");
            assert_eq!(row.requires, vec![Requirement::NewAgentForm], "{id}");
            assert_eq!(
                row.params,
                vec![ParamSpec {
                    name: param.to_string(),
                    kind,
                    optional: false,
                }],
                "{id}"
            );
            assert_eq!(row.report, report, "{id}");
        };
        pinned(
            "choose_mode",
            "chooseNewAgentMode",
            "mode",
            ParamKind::ModeRef,
            "Mode: {mode}.",
        );
        pinned(
            "choose_agent_type",
            "chooseNewAgentType",
            "agent_type",
            ParamKind::AgentTypeRef,
            "Command set to {agent_type}'s default command.",
        );
        pinned(
            "name_new_agent",
            "nameNewAgent",
            "prefix",
            ParamKind::SpokenPrefix,
            "Name set.",
        );
        pinned(
            "set_new_agent_command",
            "setNewAgentCommand",
            "command",
            ParamKind::parse("command_text").expect("the command_text kind exists"),
            "Command: \u{201c}{command}\u{201d}.",
        );
    }

    /// The form rows run only while the form is live, and only on the
    /// overview: a closed dialog, a dialog with no form, and another screen
    /// each refuse.
    #[test]
    fn voice_table_form_rows_are_gated_by_the_declared_form() {
        let table = super::table();
        let live = form();
        let no_form = VoiceNewAgent { form: None };
        for id in [
            "choose_mode",
            "choose_agent_type",
            "name_new_agent",
            "set_new_agent_command",
        ] {
            let row = table.row(id).expect("present");
            assert!(!row.callable(Screen::Overview, None, None), "{id}");
            assert!(
                !row.callable(Screen::Overview, None, Some(&no_form)),
                "{id}"
            );
            assert!(row.callable(Screen::Overview, None, Some(&live)), "{id}");
            assert!(!row.callable(Screen::Deck, None, Some(&live)), "{id}");
            assert!(!row.callable(Screen::Agent, None, Some(&live)), "{id}");
        }
    }

    /// Scenario: Load the voice command table and inspect actions that open a confirmation, including Generate config. Each names a confirmation registry entry and says nothing has happened yet; starting an agent still presses the form's Start directly.
    ///
    /// **This pin used to hold three rows, and `start_new_agent` left it
    /// deliberately** (PRD #1223, 2026-09-23): D5's start half was revisited —
    /// the reasons are in PRD #802's D5 and `docs/develop/voice-first-design.md`
    /// — so the start now presses the dialog's own Start, and the second half
    /// of this test pins that it does so honestly rather than still claiming to
    /// ask.
    #[test]
    fn voice_table_d5_rows_only_ask() {
        let table = super::table();
        let asking: Vec<(&str, &str)> = table
            .rows()
            .iter()
            .filter(|row| row.invoke.starts_with("confirm"))
            .map(|row| (row.id.as_str(), row.invoke.as_str()))
            .collect();
        assert_eq!(
            asking,
            vec![
                ("stop_agent", "confirmStopAgent"),
                ("generate_config", "confirmGenerateConfig"),
                ("close_orchestration", "confirmCloseOrchestration"),
                ("retry_inbox_message", "confirmRetryInboxMessage"),
                ("cancel_inbox_message", "confirmCancelInboxMessage"),
            ]
        );
        for (id, _) in &asking {
            let row = table.row(id).expect("present");
            assert!(
                row.report.contains("nothing has"),
                "{id}'s report must not claim an act: {}",
                row.report
            );
            assert!(
                row.description.contains("by itself") && row.description.contains("confirm"),
                "{id}'s description must say it only asks: {}",
                row.description
            );
            assert_eq!(
                row.screens,
                if matches!(*id, "stop_agent" | "generate_config") {
                    vec![Screen::Overview, Screen::Agent]
                } else if matches!(*id, "retry_inbox_message" | "cancel_inbox_message") {
                    vec![Screen::Deck]
                } else {
                    vec![Screen::Overview]
                },
                "{id}"
            );
        }
        let stop = table.row("stop_agent").expect("present");
        assert_eq!(stop.params[0].kind, ParamKind::AgentRef);
        let close = table.row("close_orchestration").expect("present");
        assert_eq!(close.params[0].kind, ParamKind::OrchestrationRef);

        // The start: the dialog's own Start, and nothing in its row may still
        // tell the model or the user that it asks first.
        let start = table.row("start_new_agent").expect("present");
        assert_eq!(start.invoke, "startNewAgent");
        assert_eq!(start.requires, vec![Requirement::NewAgentDialog]);
        assert_eq!(start.screens, vec![Screen::Overview]);
        assert!(start.params.is_empty());
        assert_eq!(start.report, "Starting the agent.");
        // Two mentions of a confirmation are the row saying it has NONE, and
        // are blanked before the check: "skip the confirmation" is a phrasing
        // this row must claim, and "has no confirmation" is what keeps it from
        // drifting to a stop, whose rows are the only others that talk about
        // one (PR #1451 round 3). Any other "confirm" still fails.
        let description = start
            .description
            .replace("\"skip the confirmation\"", "")
            .replace("has no confirmation", "");
        for claim in ["confirm", "by itself", "nothing has"] {
            assert!(
                !description.contains(claim) && !start.report.contains(claim),
                "start_new_agent still claims `{claim}`: {} / {}",
                start.description,
                start.report
            );
        }
    }

    /// The rows whose unavailable pick dispatches another row instead (PRD
    /// #1223, D3), pinned: a start with the New agent dialog closed opens it,
    /// an opener picked with the dialog open presses its Start when the words
    /// ask to start, a Daemon-selector switch picked with it open chooses the
    /// dialog's daemon (#1260), and nothing else redirects.
    #[test]
    fn voice_table_redirecting_rows_are_the_deliberate_set() {
        let redirecting: Vec<(&str, &str)> = super::table()
            .rows()
            .iter()
            .filter_map(|row| {
                row.unavailable_redirects
                    .as_deref()
                    .map(|target| (row.id.as_str(), target))
            })
            .collect();
        assert_eq!(
            redirecting,
            vec![
                ("clear_dashboard_filter", "clear_directory_filter"),
                ("switch_deck", "choose_deck"),
                ("open_new_agent", "start_new_agent"),
                ("start_new_agent", "open_new_agent"),
            ]
        );
        // Each other's targets, so they must never both be uncallable where a
        // redirect is asked for: their requirements are exact complements.
        let table = super::table();
        let open = table.row("open_new_agent").expect("present");
        let start = table.row("start_new_agent").expect("present");
        assert_eq!(open.requires, vec![Requirement::NewAgentDialogClosed]);
        assert_eq!(start.requires, vec![Requirement::NewAgentDialog]);
        let dialog = VoiceNewAgent { form: None };
        for declared in [None, Some(&dialog), Some(&form())] {
            assert_ne!(
                open.callable(Screen::Overview, None, declared),
                start.callable(Screen::Overview, None, declared),
                "{declared:?}"
            );
        }
        // The switch hands its deck to the dialog's field, which takes exactly
        // that param and redirects nowhere, so the two cannot chain; and on the
        // overview one of them is always the row that can run.
        let switch = table.row("switch_deck").expect("present");
        let choose = table.row("choose_deck").expect("present");
        assert_eq!(switch.requires, vec![Requirement::NewAgentDialogClosed]);
        assert_eq!(choose.requires, vec![Requirement::NewAgentDialog]);
        assert_eq!(choose.unavailable_redirects, None);
        let shape = |row: &CommandRow| {
            row.params
                .iter()
                .map(|param| (param.name.clone(), param.kind, param.optional))
                .collect::<Vec<_>>()
        };
        assert_eq!(shape(switch), shape(choose));
        for declared in [None, Some(&dialog), Some(&form())] {
            assert_ne!(
                switch.callable(Screen::Overview, None, declared),
                choose.callable(Screen::Overview, None, declared),
                "{declared:?}"
            );
        }
    }

    /// Scenario: a redirect can only use the same required parameters or a
    /// target with none; optionality changes the dispatch contract too.
    #[test]
    fn voice_table_rejects_an_unavailable_redirects_it_cannot_dispatch() {
        // A second row with no params, which a redirect can dispatch.
        let second = [
            "[[commands]]",
            "id = \"second\"",
            "description = \"Open the list.\"",
            "invoke = \"openList\"",
            "unavailable_hint = \"it works anywhere\"",
            "report = \"Opening the list.\"",
            "asks_to = \"open the list\"",
            "try_saying = \"open the list\"",
        ]
        .join("\n");
        let first_opens = |target: &str, then: &str| {
            format!(
                "{}\n\n{then}",
                one_row().replace(
                    "meaning = \"asks\"",
                    &format!("meaning = \"asks\"\nunavailable_redirects = \"{target}\""),
                )
            )
        };
        let table = CommandTable::parse(&first_opens("second", &second)).expect("parses");
        assert_eq!(
            table.rows()[0].unavailable_redirects.as_deref(),
            Some("second")
        );
        // Itself, or a row that does not exist.
        for bad in ["open_agent", "ghost"] {
            assert!(
                matches!(
                    CommandTable::parse(&first_opens(bad, &second)),
                    Err(TableError::UnknownUnavailableRedirect { .. })
                ),
                "{bad}"
            );
        }
        // A target with a required param takes the pick's own params (#1260),
        // so it must declare exactly those: the same name and kind parses...
        let same_param = one_row().replace("id = \"open_agent\"", "id = \"second\"");
        assert!(CommandTable::parse(&first_opens("second", &same_param)).is_ok());
        let optional_target = same_param
            .replace(
                "kind = \"agent_ref\"",
                "kind = \"agent_ref\"\noptional = true",
            )
            .replace(
                "report = \"Opening {agent}.\"",
                "report = \"Opening an agent.\"",
            )
            .replace(
                "try_saying = \"open {agent}\"",
                "try_saying = \"open an agent\"",
            );
        let required_to_optional = first_opens("second", &optional_target);
        let optional_to_required = first_opens("second", &same_param)
            .replacen(
                "kind = \"agent_ref\"",
                "kind = \"agent_ref\"\noptional = true",
                1,
            )
            .replacen(
                "report = \"Opening {agent}.\"",
                "report = \"Opening an agent.\"",
                1,
            )
            .replacen(
                "try_saying = \"open {agent}\"",
                "try_saying = \"open an agent\"",
                1,
            );
        let results: Vec<_> = [required_to_optional, optional_to_required]
            .iter()
            .map(|source| CommandTable::parse(source))
            .collect();
        let rejected: Vec<bool> = results.iter().map(Result::is_err).collect();
        assert_eq!(rejected, [true, true], "redirect errors: {results:?}");
        // ...and a required param the pick does not carry, or carries as
        // another kind, cannot be dispatched.
        for other in [
            format!(
                "{same_param}\n\n  [[commands.params]]\n  name = \"extra\"\n  kind = \"agent_ref\""
            ),
            same_param.replace("kind = \"agent_ref\"", "kind = \"deck_ref\""),
        ] {
            assert!(
                matches!(
                    CommandTable::parse(&first_opens("second", &other)),
                    Err(TableError::UnknownUnavailableRedirect { .. })
                ),
                "{other}"
            );
        }
    }

    /// The rows carrying a refuse-only `must_name` guard (PRD #1733;
    /// `heard_as_also` under PRD #1223, D1), pinned with their words:
    /// `close_orchestration`, the row that stops several agents at once, whose
    /// verbs are also the words a user closes a view with, and PRD #1885's
    /// `approve_project_commands`, which approves project commands only when
    /// the user said "approve", PRD #1886's two answers to the stop-deck
    /// question, which answer only when the answer was said, and issue #2148's
    /// `cancel_inbox_message`, which cancels a deck message only when the user
    /// said "message".
    #[test]
    fn voice_table_conjunctive_rows_are_the_deliberate_set() {
        let conjunctive: Vec<(&str, Vec<&str>)> = super::table()
            .rows()
            .iter()
            .filter(|row| !row.must_name.is_empty())
            .map(|row| {
                (
                    row.id.as_str(),
                    row.must_name.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            conjunctive,
            vec![
                // PRD #1885: a start that never said "approve" ("start it",
                // "go ahead") is `start_new_agent`'s and must not approve
                // project commands.
                ("approve_project_commands", vec!["approve"]),
                // PRD #1886: the stop-deck question's answers. A bare "stop"
                // is `stop_agent`'s and a bare "close" dismisses the question
                // unanswered, so each answer must be said.
                ("keep_deck_stop_to_me", vec!["keep", "only me", "myself"]),
                ("let_agents_stop_deck", vec!["let", "allow"]),
                (
                    "close_orchestration",
                    vec![
                        "orchestration",
                        "run",
                        "every role",
                        "all roles",
                        "all the roles"
                    ]
                ),
                // Issue #2148: "cancel" alone is `close`'s, which closes what
                // is on top; cancelling a deck message names the message.
                ("cancel_inbox_message", vec!["message", "messages"])
            ]
        );
    }

    /// D1's model-pick guard: these view phrases name no orchestration and
    /// neither stop row takes "close" as its reference verb. The agent pane's
    /// explicit whole-utterance close phrases bypass the model (#1402).
    #[test]
    fn voice_table_model_close_picks_keep_the_view_guard() {
        let table = super::table();
        let stop = table.row("stop_agent").expect("present");
        assert!(
            !stop
                .action_words
                .iter()
                .any(|word| spoken_words(word).contains(&"close".to_string())),
            "stop_agent must not take close for its verb: {:?}",
            stop.action_words
        );
        let orchestration = table.row("close_orchestration").expect("present");
        for said in [
            "close the agent",
            "close the agent screen",
            "close the billing agent",
        ] {
            let words = spoken_words(said);
            assert!(
                !orchestration
                    .must_name
                    .iter()
                    .any(|entry| words.contains(entry)),
                "{said} must not name an orchestration"
            );
        }
    }

    /// The rows carrying a refuse-only `must_not_say` guard (PRD #1733),
    /// pinned: exactly `stop_agent`, refused by "close" — D1 held in code.
    #[test]
    fn voice_table_rows_refused_by_a_word_are_the_deliberate_set() {
        let refused: Vec<(&str, Vec<&str>)> = super::table()
            .rows()
            .iter()
            .filter(|row| !row.must_not_say.is_empty())
            .map(|row| {
                (
                    row.id.as_str(),
                    row.must_not_say.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(refused, vec![("stop_agent", vec!["close"])]);
    }

    /// The rows carrying `action_words` (PRD #1733), pinned: exactly the rows
    /// whose references are read with the action's verb set aside — the
    /// agent references (`open_agent`, `open_pr`, `stop_agent`), the daemon
    /// a required `deck` may be read from ([`super::super::outcome`]'s
    /// `names_the_daemon`: `switch_deck`, `choose_deck`) and the daemon the
    /// Host figures and the interrupted work are asked for
    /// (`show_host_metrics`, `show_interrupted_work`). A list anywhere else
    /// would be read by nothing.
    #[test]
    fn voice_table_action_words_are_the_reference_readers_set() {
        let with_words: Vec<&str> = super::table()
            .rows()
            .iter()
            .filter(|row| !row.action_words.is_empty())
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(
            with_words,
            vec![
                "open_agent",
                "show_host_metrics",
                "show_interrupted_work",
                "switch_deck",
                "open_pr",
                "choose_deck",
                "stop_agent"
            ]
        );
    }

    /// "start it" needs the dialog OPEN, not a complete form: an incomplete
    /// form is the dialog's sentence to say, so the row must reach it.
    #[test]
    fn voice_table_start_needs_the_dialog_open_and_nothing_more() {
        let table = super::table();
        let start = table.row("start_new_agent").expect("present");
        let open_no_form = VoiceNewAgent { form: None };
        assert!(!start.callable(Screen::Overview, None, None));
        assert!(start.callable(Screen::Overview, None, Some(&open_no_form)));
        assert!(start.callable(Screen::Overview, None, Some(&form())));
        assert!(!start.callable(Screen::Deck, None, Some(&open_no_form)));
    }

    /// #1263 and #1247 — the deck field's row and Discard's, pinned: each runs
    /// whenever the dialog is OPEN, form or no form, because choosing a deck is
    /// how the form becomes live and discarding needs no form at all. The deck
    /// is required on `choose_deck` — there is nothing to choose without one —
    /// and Discard takes nothing.
    #[test]
    fn voice_table_deck_and_discard_rows_need_the_dialog_open_and_nothing_more() {
        let table = super::table();
        let open_no_form = VoiceNewAgent { form: None };
        for (id, invoke, params) in [
            (
                "choose_deck",
                "chooseNewAgentDeck",
                vec![ParamSpec {
                    name: "deck".to_string(),
                    kind: ParamKind::DeckRef,
                    optional: false,
                }],
            ),
            ("discard_new_agent", "discardNewAgent", vec![]),
        ] {
            let row = table.row(id).expect("present");
            assert_eq!(row.invoke, invoke, "{id}");
            assert_eq!(row.requires, vec![Requirement::NewAgentDialog], "{id}");
            assert_eq!(row.params, params, "{id}");
            assert!(!row.callable(Screen::Overview, None, None), "{id}");
            assert!(
                row.callable(Screen::Overview, None, Some(&open_no_form)),
                "{id}"
            );
            assert!(row.callable(Screen::Overview, None, Some(&form())), "{id}");
            assert!(
                !row.callable(Screen::Deck, None, Some(&open_no_form)),
                "{id}"
            );
        }
        // Its verb is the field's own name, "daemon" (or "deck", its name
        // before #1045, or "demon", how speech-to-text writes it): those are
        // the words set aside before a daemon is read from the rest of the
        // sentence, so "daemon build box" names the build box and not a daemon
        // called Daemon.
        assert_eq!(
            table.row("choose_deck").expect("present").action_words,
            vec![
                "daemon".to_string(),
                "deck".to_string(),
                "demon".to_string()
            ]
        );
    }

    /// The Command decision, as a property (PR #1451 round 4, decision D8 —
    /// which reversed "no row dictates the command line"): exactly one row
    /// sets Command to words, it takes them only through the transcript-held
    /// `command_text` kind, and it starts nothing — a start stays the separate
    /// `start_new_agent`. No form row tells the model any more that Command is
    /// typed by hand, since that would steer "set the command to …" away
    /// from the row that does it.
    #[test]
    fn voice_table_the_command_row_takes_only_the_users_words() {
        let table = super::table();
        let command_text = ParamKind::parse("command_text").expect("the command_text kind exists");
        let takes_command_text: Vec<&str> = table
            .rows()
            .iter()
            .filter(|row| row.params.iter().any(|param| param.kind == command_text))
            .map(|row| row.id.as_str())
            .collect();
        // Issue #2663: `add_deck_with_agent` takes the user's words for an
        // agent's NAME, which the dialog resolves against the installed agents
        // and never runs; it sets no Command field.
        assert_eq!(
            takes_command_text,
            vec!["add_deck_with_agent", "set_new_agent_command"]
        );
        let add_deck = table.row("add_deck_with_agent").expect("present");
        assert_eq!(add_deck.invoke, "addDeckWithAgent");
        assert!(add_deck.requires.is_empty(), "{:?}", add_deck.requires);
        assert_eq!(add_deck.params.len(), 1);
        assert_eq!(add_deck.params[0].name, "agent");
        let row = table.row("set_new_agent_command").expect("present");
        assert_ne!(row.invoke, "startNewAgent");
        assert!(
            !row.description.to_lowercase().contains("starts at once"),
            "{}",
            row.description
        );
        let form_rows: Vec<&str> = table
            .rows()
            .iter()
            .filter(|row| row.requires.contains(&Requirement::NewAgentForm))
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(
            form_rows,
            vec![
                "choose_mode",
                "choose_agent_type",
                "name_new_agent",
                "set_new_agent_command",
                "run_new_agent_in_substrate",
                "run_new_agent_locally",
            ],
            "a new form row is a decision about the Command field too — see commands.toml"
        );
        for id in &form_rows {
            let row = table.row(id).expect("present");
            assert!(
                !row.description.contains("typed by hand"),
                "{id} still tells the model Command is typed by hand: {}",
                row.description
            );
        }
    }

    /// PR #1451 round 3, change 4: turning the page of whatever list on screen
    /// is split into pages while voice is on — the Daemons screen's tiles, the
    /// New agent dialog's directories and modes. On the agent dashboard, which
    /// scrolls instead (issue #1492), the app scrolls it by a screen.
    /// Pinned by value; neither takes a param or needs a declaration, because
    /// the app answers "nothing here has pages" itself, and neither is
    /// callable over an agent's pane, where nothing pages.
    #[test]
    fn voice_table_page_rows_are_pinned_by_value() {
        let table = super::table();
        for (id, invoke, report, word) in [
            ("next_page", "nextPage", "Next page.", "next"),
            (
                "previous_page",
                "previousPage",
                "Previous page.",
                "previous",
            ),
        ] {
            let row = table
                .row(id)
                .unwrap_or_else(|| panic!("{id} is in the table"));
            assert_eq!(row.invoke, invoke, "{id}");
            assert_eq!(row.screens, vec![Screen::Deck, Screen::Overview], "{id}");
            assert!(row.requires.is_empty(), "{id}");
            assert!(row.params.is_empty(), "{id}");
            assert_eq!(row.report, report, "{id}");
            assert_eq!(row.meaning, Meaning::Asks, "{id}");
            assert!(row.description.to_lowercase().contains(word), "{id}");
            assert!(row.callable(Screen::Overview, None, None), "{id}");
            assert!(row.callable(Screen::Deck, None, None), "{id}");
            assert!(!row.callable(Screen::Agent, None, None), "{id}");
        }
        let back = table.row("previous_page").expect("present");
        assert!(back.description.to_lowercase().contains("back"));
    }

    /// Issue #1492: scrolling the agent dashboard, which no longer splits into
    /// pages while voice is on. Pinned by value: no params, the dashboard, an
    /// open agent's pane (issue #1673) and a pull request open in the app, and
    /// callable only while the New agent dialog is closed, since the dashboard
    /// is what they scroll and the dialog covers it. Each one's
    /// description names its direction's word, which is what the meaning
    /// check reads it by.
    #[test]
    fn voice_table_scroll_rows_are_pinned_by_value() {
        let table = super::table();
        let dialog = VoiceNewAgent { form: None };
        for (id, invoke, report, word, opposite) in [
            ("scroll_down", "scrollDown", "Scrolling down.", "down", "up"),
            ("scroll_up", "scrollUp", "Scrolling up.", "up", "down"),
            (
                "scroll_to_top",
                "scrollToTop",
                "Scrolled to the top.",
                "top",
                "bottom",
            ),
            (
                "scroll_to_bottom",
                "scrollToBottom",
                "Scrolled to the bottom.",
                "bottom",
                "top",
            ),
        ] {
            let row = table
                .row(id)
                .unwrap_or_else(|| panic!("{id} is in the table"));
            assert_eq!(row.invoke, invoke, "{id}");
            // PRD #1401: and over a pull request open in the app, whose page
            // they scroll. Issue #1673: and over an open agent's pane.
            assert_eq!(
                row.screens,
                vec![Screen::Overview, Screen::Agent, Screen::PullRequest],
                "{id}"
            );
            assert_eq!(
                row.requires,
                vec![Requirement::NewAgentDialogClosed],
                "{id}"
            );
            assert!(row.params.is_empty(), "{id}");
            assert_eq!(row.report, report, "{id}");
            assert_eq!(row.meaning, Meaning::Asks, "{id}");
            assert!(row.description.to_lowercase().contains(word), "{id}");
            assert_ne!(word, opposite, "{id}");
            assert!(row.callable(Screen::Overview, None, None), "{id}");
            assert!(
                !row.callable(Screen::Overview, None, Some(&dialog)),
                "{id}: under the New agent dialog"
            );
            assert!(!row.callable(Screen::Deck, None, None), "{id}");
            assert!(row.callable(Screen::Agent, None, None), "{id}");
            assert!(row.callable(Screen::PullRequest, None, None), "{id}");
        }
    }

    /// Scenario: PRD #1401's two rows. "open the PR" is the agent dashboard's
    /// and the agent screen's, and takes the agent it names as an optional
    /// `agent_ref` (no name on the agent screen is the open pane's agent);
    /// "open it in the browser" is the pull request browser's own and takes
    /// no param. Both are read by meaning, their descriptions name their own
    /// words, and both only change what is on screen.
    #[test]
    fn voice_table_pull_request_rows_are_pinned_by_value() {
        let table = super::table();
        let open = table.row("open_pr").expect("open_pr is in the table");
        assert_eq!(open.invoke, "openPullRequest");
        assert_eq!(open.screens, vec![Screen::Overview, Screen::Agent]);
        assert!(open.requires.is_empty());
        assert_eq!(
            open.params,
            vec![ParamSpec {
                name: "agent".to_string(),
                kind: ParamKind::AgentRef,
                optional: true,
            }]
        );
        assert_eq!(open.meaning, Meaning::Asks);
        assert!(open.description.to_lowercase().contains("pull request"));
        assert!(open.action_words.iter().any(|word| word == "pr"));
        for screen in [Screen::Deck, Screen::PullRequest] {
            assert!(!open.callable(screen, None, None), "open_pr on {screen}");
        }
        assert!(open.callable(Screen::Overview, None, None));
        assert!(open.callable(Screen::Agent, None, None));

        let handoff = table
            .row("open_pr_in_browser")
            .expect("open_pr_in_browser is in the table");
        assert_eq!(handoff.invoke, "openPullRequestInBrowser");
        assert_eq!(handoff.screens, vec![Screen::PullRequest]);
        assert!(handoff.params.is_empty());
        assert_eq!(handoff.meaning, Meaning::Asks);
        assert!(handoff.description.to_lowercase().contains("browser"));
        for screen in [Screen::Deck, Screen::Overview, Screen::Agent] {
            assert!(
                !handoff.callable(screen, None, None),
                "open_pr_in_browser on {screen}"
            );
        }
    }

    #[test]
    fn voice_table_directory_rows_are_gated_by_requires() {
        let table = super::table();
        let with_parent = listing(true);
        let at_root = listing(false);
        let row = |id: &str| table.row(id).expect("present");
        for id in [
            "open_dir",
            "use_this_directory",
            "filter_directories",
            "clear_directory_filter",
        ] {
            assert!(
                !row(id).callable(Screen::Overview, None, None),
                "{id}: dialog closed"
            );
            assert!(
                row(id).callable(Screen::Overview, Some(&with_parent), None),
                "{id}"
            );
            assert!(
                row(id).callable(Screen::Overview, Some(&at_root), None),
                "{id}"
            );
            assert!(
                !row(id).callable(Screen::Deck, Some(&with_parent), None),
                "{id}: off the overview"
            );
        }
        assert!(!row("go_to_parent").callable(Screen::Overview, None, None));
        assert!(row("go_to_parent").callable(Screen::Overview, Some(&with_parent), None));
        assert!(
            !row("go_to_parent").callable(Screen::Overview, Some(&at_root), None),
            "a root has no `..` to go to"
        );
        assert!(!row("go_to_parent").callable(Screen::Agent, Some(&with_parent), None));
    }

    #[test]
    fn voice_table_absent_requires_needs_nothing() {
        let parsed = CommandTable::parse(&one_row()).expect("parses");
        let row = &parsed.rows()[0];
        assert!(row.requires.is_empty());
        assert!(row.callable(Screen::Deck, None, None));
    }

    #[test]
    fn voice_table_parses_requires_and_rejects_an_unknown_requirement() {
        let source = one_row().replace(
            "screens = [\"deck\"]",
            "screens = [\"deck\"]\nrequires = [\"parent_directory\", \"parent_directory\"]",
        );
        let parsed = CommandTable::parse(&source).expect("parses");
        // A repeat is folded, as a repeated screen is.
        assert_eq!(
            parsed.rows()[0].requires,
            vec![Requirement::ParentDirectory]
        );

        let source = one_row().replace(
            "screens = [\"deck\"]",
            "screens = [\"deck\"]\nrequires = [\"dialog_open\"]",
        );
        let error = CommandTable::parse(&source).expect_err("refused");
        assert_eq!(
            error,
            TableError::UnknownRequirement {
                id: "open_agent".to_string(),
                requirement: "dialog_open".to_string(),
            }
        );
        let message = error.to_string();
        assert!(
            message.contains("`directory_listing`, `parent_directory`"),
            "{message}"
        );
    }

    #[test]
    fn voice_table_row_lookup_is_by_exact_id() {
        let table = super::table();
        assert!(table.row("open_agent").is_some());
        assert!(table.row("open_Agent").is_none());
        assert!(table.row(NO_MATCH_ACTION).is_none());
    }

    /// Scenario (PRD #2557, round 18): the table voice uses in a window
    /// without the Fleet view has none of its rows, and the view switch
    /// describes and refuses with two views and no word of the fleet; every
    /// other row is the shipped one, in the shipped order. With the Fleet view
    /// shown it is the shipped table itself.
    #[test]
    fn voice_table_for_a_hidden_fleet_view_is_the_table_without_it() {
        let full = super::table();
        assert!(std::ptr::eq(table_for(true), full));
        for id in FLEET_VIEW_ROWS {
            assert!(full.row(id).is_some(), "{id} is a shipped row");
        }

        let hidden = table_for(false);
        for id in FLEET_VIEW_ROWS {
            assert!(hidden.row(id).is_none(), "{id} is offered without Fleet");
        }
        let switch = hidden.row(OVERVIEW_MODE_ROW).expect("the view switch");
        for text in [&switch.description, &switch.asks_to, &switch.try_saying] {
            assert!(!text.to_lowercase().contains("fleet"), "{text}");
        }
        assert!(switch.description.contains("between its two views"));
        assert!(hidden.rows().iter().all(|row| !row.offers_fleet_view));
        assert!(full.rows().iter().all(|row| row.offers_fleet_view));

        let others = |table: &CommandTable| -> Vec<CommandRow> {
            table
                .rows()
                .iter()
                .filter(|row| !FLEET_VIEW_ROWS.contains(&row.id.as_str()))
                .filter(|row| row.id != OVERVIEW_MODE_ROW)
                .map(|row| CommandRow {
                    offers_fleet_view: true,
                    ..row.clone()
                })
                .collect()
        };
        assert_eq!(others(hidden), others(full));
    }

    /// Scenario (PRD #2557): every shipped row whose id or registry entry
    /// names the fleet is one [`table_for`] leaves out while the Fleet view is
    /// hidden, so a Fleet row added later cannot reach a window without it by
    /// being left off the list.
    #[test]
    fn voice_table_every_fleet_row_is_gated() {
        for row in super::table().rows() {
            let names_fleet =
                row.id.contains("fleet") || row.invoke.to_lowercase().contains("fleet");
            assert_eq!(
                names_fleet,
                FLEET_VIEW_ROWS.contains(&row.id.as_str()),
                "{}",
                row.id
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The raw shape, deserialized before anything is validated.
//
// Every required column is `Option` here so its absence becomes a NAMED
// rejection above rather than serde's own "missing field", which is a generic
// parse failure and does not say which row.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    #[serde(default)]
    commands: Vec<RawCommand>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCommand {
    id: Option<String>,
    description: Option<String>,
    invoke: Option<String>,
    screens: Option<Vec<String>>,
    requires: Option<Vec<String>>,
    unavailable_hint: Option<String>,
    report: Option<String>,
    asks_to: Option<String>,
    try_saying: Option<String>,
    meaning: Option<String>,
    whole_while: Option<String>,
    must_name: Option<Vec<String>>,
    must_not_say: Option<Vec<String>>,
    action_words: Option<Vec<String>>,
    unavailable_redirects: Option<String>,
    ungrounded: Option<String>,
    #[serde(default)]
    params: Vec<RawParam>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawParam {
    name: Option<String>,
    kind: Option<String>,
    optional: Option<bool>,
}

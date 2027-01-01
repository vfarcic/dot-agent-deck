//! Issue #2936: what changed in an orchestration since it was approved.
//!
//! `Review project commands` asks the user to approve text. When that text
//! replaces text they approved before, this module says what is different:
//! per role, the fields that differ, each as removed and added lines with a
//! few lines of context, and one summary sentence for the whole
//! orchestration. The TUI's prompt ([`crate::trust_prompt`]), the desktop
//! app's dialog and `dot-agent-deck trust approve` ([`crate::trust_cli`])
//! all show this one comparison in these words (CLAUDE.md rule 22).
//!
//! It is presentation only. What an approval covers stays the full current
//! text and its digest ([`crate::project_trust::digest`]), whatever a client
//! shows of it, and the full text stays one key away in both clients.
//!
//! Every string in a [`ReviewChange`] except [`ReviewChange::removed`] is
//! already escaped for display. A changed line is also shown so that two
//! different lines do not read the same: where a removed and an added line
//! differ only in spacing or in characters that draw nothing, those
//! characters are drawn ([`Marking::Spacing`]), and where the escaped forms
//! of two different lines would still be equal, every backslash and
//! character outside ASCII is spelled out ([`Marking::Everything`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::time::{Duration, Instant};

use serde::Serialize;
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline, group_diff_ops};

use crate::project_trust::{ApprovedRole, ProjectTrustView, RoleChange};
use crate::trust_prompt::{
    CLEAR_FALSE, CLEAR_LABEL, CLEAR_TRUE, START_FALSE, START_LABEL, START_TRUE,
};
use crate::untrusted_text::escape_control_and_bidi;

/// Unchanged lines shown on each side of a change.
const CONTEXT_LINES: usize = 3;

/// How long comparing one orchestration may look for the shortest difference.
/// Past it the comparison is coarser (more lines shown as replaced), never
/// wrong: a config is up to a megabyte of someone else's text.
const COMPARE_BUDGET: Duration = Duration::from_millis(200);

/// Added to the label of a changed `command` or `agent`.
pub const RUNS_AS_YOU: &str = "this is what runs as you";

/// Said of a field the approval had no value for.
pub const NOT_SET_BEFORE: &str = "not set before";

/// Said of a field the config no longer sets.
pub const NO_LONGER_SET: &str = "no longer set";

/// Said of a field in which a space is drawn as `·`.
pub const SPACES_DRAWN: &str = "· is a space";

/// How a space is drawn where it would otherwise not be seen.
const SPACE_MARK: char = '·';

/// What a [`DiffRow`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    /// A line both texts have.
    Context,
    /// A line of the approved text that is gone.
    Removed,
    /// A line the approved text did not have.
    Added,
    /// Stands for unchanged lines that are left out, and says how many.
    Skipped,
}

impl RowKind {
    /// The marker drawn before the row, so colour is never the only sign.
    pub fn marker(self) -> &'static str {
        match self {
            RowKind::Context => " ",
            RowKind::Removed => "-",
            RowKind::Added => "+",
            RowKind::Skipped => "…",
        }
    }
}

/// A stretch of one row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub text: String,
    /// The words that differ from the line this one replaced or was replaced
    /// by. Not set when the two lines have little in common.
    pub changed: bool,
}

/// One row of a field's comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffRow {
    pub kind: RowKind,
    pub parts: Vec<Part>,
}

impl DiffRow {
    fn plain(kind: RowKind, text: String) -> Self {
        DiffRow {
            kind,
            parts: vec![Part {
                text,
                changed: false,
            }],
        }
    }

    /// The row's text, without its marker.
    pub fn text(&self) -> String {
        self.parts.iter().map(|p| p.text.as_str()).collect()
    }
}

/// One field of a role that differs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldDiff {
    pub label: &'static str,
    /// Whether the field decides what runs as the user: `command` or `agent`.
    pub runs: bool,
    /// What to say beside the label.
    pub notes: Vec<&'static str>,
    pub rows: Vec<DiffRow>,
}

impl FieldDiff {
    /// `command (this is what runs as you)`: the field's heading.
    pub fn heading(&self) -> String {
        if self.notes.is_empty() {
            self.label.to_string()
        } else {
            format!("{} ({})", self.label, self.notes.join("; "))
        }
    }
}

/// One role that changed or is new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoleDiff {
    pub name: String,
    /// Its place among the orchestration's current roles.
    pub index: usize,
    pub change: RoleChange,
    /// The fields that differ. Empty for a new role, which has nothing to
    /// compare with and is shown in full.
    pub fields: Vec<FieldDiff>,
    /// The labels of the fields it has that did not change.
    pub same: Vec<&'static str>,
}

/// The roles' order, when roles both texts have moved past each other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderDiff {
    pub before: String,
    pub after: String,
}

/// What changed in an orchestration since it was approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewChange {
    /// `2 prompts changed, no commands changed`.
    pub summary: String,
    /// Whether what runs as the user changed: a `command`, an `agent` or a
    /// new role.
    pub runs: bool,
    /// The changed and new roles, in the orchestration's current order.
    pub roles: Vec<RoleDiff>,
    /// The approved text of each role that is gone. Raw: a client escapes it
    /// as it does a current role's, its name with [`shown_name`].
    #[serde(skip)]
    pub removed: Vec<ApprovedRole>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<OrderDiff>,
    /// The names of the roles that did not change, each ready for a list
    /// joined with commas.
    pub unchanged: Vec<String>,
}

/// For each current role, the approved role it is compared with, by position.
/// Roles are paired by name. A config may name two roles alike: those whose
/// text did not change are paired first and the rest in turn, so the one that
/// is gone is the one reported as removed.
fn pair(approved: &[ApprovedRole], current: &[ApprovedRole]) -> Vec<Option<usize>> {
    let text = |role: &ApprovedRole| {
        let role = role.clone();
        (
            (role.name, role.command, role.agent),
            (role.start, role.clear),
            (role.description, role.prompt_template),
        )
    };
    let mut same: HashMap<_, VecDeque<usize>> = HashMap::new();
    for (at, role) in approved.iter().enumerate() {
        same.entry(text(role)).or_default().push_back(at);
    }
    let mut paired: Vec<Option<usize>> = current
        .iter()
        .map(|role| same.get_mut(&text(role)).and_then(VecDeque::pop_front))
        .collect();
    let taken: HashSet<usize> = paired.iter().flatten().copied().collect();
    let mut left: HashMap<&str, VecDeque<usize>> = HashMap::new();
    for (at, role) in approved.iter().enumerate() {
        if !taken.contains(&at) {
            left.entry(role.name.as_str()).or_default().push_back(at);
        }
    }
    for (role, with) in current.iter().zip(&mut paired) {
        if with.is_none() {
            *with = left
                .get_mut(role.name.as_str())
                .and_then(VecDeque::pop_front);
        }
    }
    paired
}

/// A role's name as every review shows it: a character that draws nothing,
/// a space at either end and a backslash are spelled out, so two names that
/// differ in those are not shown alike.
pub fn shown_name(name: &str) -> String {
    let start = name.len() - name.trim_start_matches(' ').len();
    let end = name.trim_end_matches(' ').len();
    let mut out = String::with_capacity(name.len());
    for (at, c) in name.char_indices() {
        match c {
            ' ' if at >= start && at < end => out.push(' '),
            '\\' => out.push_str("\\\\"),
            _ if c.is_control() => out.extend(c.escape_default()),
            _ if !crate::fleet_view::visible(c) => out.extend(c.escape_unicode()),
            _ => out.push(c),
        }
    }
    escape_control_and_bidi(&out)
}

/// [`shown_name`] for a list of names: in quotes when it holds more than
/// letters, digits, spaces, `-`, `_` and `.`, so a comma in a name does not
/// read as the end of it.
fn listed_name(name: &str) -> String {
    let shown = shown_name(name);
    if !shown.is_empty()
        && shown
            .chars()
            .all(|c| c.is_alphanumeric() || " -_.".contains(c))
    {
        shown
    } else {
        format!("\"{}\"", shown.replace('"', "\\\""))
    }
}

impl ReviewChange {
    /// What changed in `view` since it was approved, or `None` when there is
    /// nothing to compare with: it was never approved, or the daemon is too
    /// old to send the approved text.
    pub fn of(view: &ProjectTrustView) -> Option<Self> {
        let approved = view.approved_roles.as_deref()?;
        let current: Vec<ApprovedRole> = view.roles.iter().map(|r| r.text.clone()).collect();
        (view.state == "changed").then(|| Self::between(approved, &current))
    }

    /// What changed from `approved` to `current`.
    pub fn between(approved: &[ApprovedRole], current: &[ApprovedRole]) -> Self {
        let deadline = Instant::now() + COMPARE_BUDGET;
        let paired = pair(approved, current);

        let mut roles = Vec::new();
        let mut unchanged = Vec::new();
        for (index, (role, with)) in current.iter().zip(&paired).enumerate() {
            let name = shown_name(&role.name);
            match with.map(|at| &approved[at]) {
                None => roles.push(RoleDiff {
                    name,
                    index,
                    change: RoleChange::New,
                    fields: Vec::new(),
                    same: Vec::new(),
                }),
                Some(old) if old == role => unchanged.push(listed_name(&role.name)),
                Some(old) => {
                    let (fields, same) = compare_role(old, role, deadline);
                    roles.push(RoleDiff {
                        name,
                        index,
                        change: RoleChange::Changed,
                        fields,
                        same,
                    });
                }
            }
        }
        // The approved positions of the roles both texts have, in the order
        // the current text has them.
        let after: Vec<usize> = paired.iter().flatten().copied().collect();
        let kept: HashSet<usize> = after.iter().copied().collect();
        let removed: Vec<ApprovedRole> = approved
            .iter()
            .enumerate()
            .filter(|(at, _)| !kept.contains(at))
            .map(|(_, role)| role.clone())
            .collect();
        let order = (!after.is_sorted()).then(|| {
            let mut before = after.clone();
            before.sort_unstable();
            // Roles that share a name are told apart by their number in the
            // approved order.
            let mut count: HashMap<&str, usize> = HashMap::new();
            let mut number: HashMap<usize, usize> = HashMap::new();
            for &at in &before {
                let nth = count.entry(approved[at].name.as_str()).or_default();
                *nth += 1;
                number.insert(at, *nth);
            }
            let names = |order: &[usize]| {
                order
                    .iter()
                    .map(|at| {
                        let name = approved[*at].name.as_str();
                        let shown = listed_name(name);
                        if count[name] > 1 {
                            format!("{shown} #{}", number[at])
                        } else {
                            shown
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            OrderDiff {
                before: names(&before),
                after: names(&after),
            }
        });

        let added = roles.iter().filter(|r| r.change == RoleChange::New).count();
        ReviewChange {
            summary: summary(&roles, added, removed.len(), order.is_some()),
            runs: added > 0 || roles.iter().any(|r| r.fields.iter().any(|f| f.runs)),
            roles,
            removed,
            order,
            unchanged,
        }
    }
}

const COMMAND: &str = "command";
const AGENT: &str = "agent";
const DESCRIPTION: &str = "description";
const PROMPT: &str = "prompt";

/// The one-line summary. It says outright when no command changed, unless a
/// role was added, whose command is new.
fn summary(roles: &[RoleDiff], added: usize, removed: usize, order: bool) -> String {
    let changed = |label: &str| {
        roles
            .iter()
            .flat_map(|r| &r.fields)
            .filter(|f| f.label == label)
            .count()
    };
    let counted = |n: usize, what: &str, verb: &str| {
        (n > 0).then(|| format!("{n} {what}{} {verb}", if n == 1 { "" } else { "s" }))
    };
    let commands = changed(COMMAND);
    let mut parts: Vec<String> = [
        counted(commands, "command", "changed"),
        counted(changed(AGENT), "agent", "changed"),
        counted(added, "role", "added"),
        counted(removed, "role", "removed"),
        counted(changed(PROMPT), "prompt", "changed"),
        counted(changed(DESCRIPTION), "description", "changed"),
        counted(changed(START_LABEL), "start flag", "changed"),
        counted(changed(CLEAR_LABEL), "clear flag", "changed"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if order {
        if parts.is_empty() {
            return "only the order of the roles changed".to_string();
        }
        parts.push("the order of the roles changed".to_string());
    }
    if commands == 0 && added == 0 {
        parts.push("no commands changed".to_string());
    }
    parts.join(", ")
}

/// The fields of `new` that differ from `old`, and the labels of those it has
/// that do not.
fn compare_role(
    old: &ApprovedRole,
    new: &ApprovedRole,
    deadline: Instant,
) -> (Vec<FieldDiff>, Vec<&'static str>) {
    let flag = |on: bool, yes: &'static str, no: &'static str| Some(if on { yes } else { no });
    let fields = [
        (
            COMMAND,
            true,
            Some(old.command.as_str()),
            Some(new.command.as_str()),
        ),
        (AGENT, true, old.agent.as_deref(), new.agent.as_deref()),
        (
            START_LABEL,
            false,
            flag(old.start, START_TRUE, START_FALSE),
            flag(new.start, START_TRUE, START_FALSE),
        ),
        (
            CLEAR_LABEL,
            false,
            flag(old.clear, CLEAR_TRUE, CLEAR_FALSE),
            flag(new.clear, CLEAR_TRUE, CLEAR_FALSE),
        ),
        (
            DESCRIPTION,
            false,
            old.description.as_deref(),
            new.description.as_deref(),
        ),
        (
            PROMPT,
            false,
            old.prompt_template.as_deref(),
            new.prompt_template.as_deref(),
        ),
    ];
    let mut differ = Vec::new();
    let mut same = Vec::new();
    for (label, runs, before, after) in fields {
        if before == after {
            if after.is_some() {
                same.push(label);
            }
            continue;
        }
        let (rows, spaces_drawn) = compare_text(before, after, deadline);
        let mut notes = Vec::new();
        if runs {
            notes.push(RUNS_AS_YOU);
        }
        match (before, after) {
            (None, _) => notes.push(NOT_SET_BEFORE),
            (_, None) => notes.push(NO_LONGER_SET),
            _ => {}
        }
        if spaces_drawn {
            notes.push(SPACES_DRAWN);
        }
        differ.push(FieldDiff {
            label,
            runs,
            notes,
            rows,
        });
    }
    (differ, same)
}

/// The lines of a field, split at `\n` alone: a `\r` before it stays in the
/// line, and a line break at the end of the text is an empty last line, so a
/// change of either is a change of a line. A field that is not set has none.
fn lines(text: Option<&str>) -> Vec<&str> {
    text.map(|t| t.split('\n').collect()).unwrap_or_default()
}

/// The rows comparing `before` with `after`, and whether a space is drawn as
/// [`SPACE_MARK`] in any.
fn compare_text(
    before: Option<&str>,
    after: Option<&str>,
    deadline: Instant,
) -> (Vec<DiffRow>, bool) {
    let old = lines(before);
    let new = lines(after);
    let ops = diff(&old, &new, deadline);
    let mut rows = Vec::new();
    let mut spaces_drawn = false;
    // The first new line not shown yet, to count what is left out.
    let mut shown_to = 0;
    for op in group_diff_ops(ops, CONTEXT_LINES).into_iter().flatten() {
        let start = op.new_range().start;
        push_skipped(&mut rows, start - shown_to);
        shown_to = op.new_range().end;
        if let DiffOp::Equal { new_index, len, .. } = op {
            rows.extend(
                new[new_index..new_index + len]
                    .iter()
                    .map(|line| DiffRow::plain(RowKind::Context, escape_control_and_bidi(line))),
            );
        } else {
            spaces_drawn |= push_replaced(
                &mut rows,
                &old[op.old_range()],
                &new[op.new_range()],
                deadline,
            );
        }
    }
    push_skipped(&mut rows, new.len() - shown_to);
    (rows, spaces_drawn)
}

fn diff<T: Eq + Hash>(old: &[T], new: &[T], deadline: Instant) -> Vec<DiffOp> {
    // `RawMyers` looks for the shortest difference until the deadline;
    // `Myers` may settle for a longer one before it.
    capture_diff_slices_deadline(Algorithm::RawMyers, old, new, Some(deadline))
}

fn push_skipped(rows: &mut Vec<DiffRow>, count: usize) {
    if count > 0 {
        rows.push(DiffRow::plain(
            RowKind::Skipped,
            format!(
                "{count} unchanged line{}",
                if count == 1 { "" } else { "s" }
            ),
        ));
    }
}

/// How much of a changed line is spelled out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marking {
    /// Escaped as the full text is, plus what draws nothing wherever it is
    /// and the spaces at the line's end.
    Ends,
    /// Every space, and every other character that draws nothing.
    Spacing,
    /// As [`Self::Spacing`], and every backslash and character outside ASCII,
    /// so two different lines are never drawn alike.
    Everything,
}

/// `c` as a changed line shows it. `at_end`: it is one of the spaces the line
/// ends with.
fn shown(c: char, marking: Marking, at_end: bool) -> String {
    use crate::fleet_view::{always_refused, visible};
    match (marking, c) {
        (Marking::Ends, ' ') if !at_end => " ".to_string(),
        (_, ' ') => SPACE_MARK.to_string(),
        (Marking::Everything, '\\') => "\\\\".to_string(),
        _ if c.is_control() => c.escape_default().to_string(),
        (Marking::Everything, _) if !c.is_ascii() => c.escape_unicode().to_string(),
        (Marking::Spacing, _) if !visible(c) => c.escape_unicode().to_string(),
        _ if always_refused(c) => c.escape_unicode().to_string(),
        _ => c.to_string(),
    }
}

fn shown_line(line: &str, marking: Marking) -> String {
    let end = line.trim_end_matches(' ').len();
    line.char_indices()
        .map(|(at, c)| shown(c, marking, at >= end))
        .collect()
}

/// The marking each of `old` and of `new`, the lines that replaced them,
/// needs so that no removed line is drawn as a different added one.
fn markings(old: &[&str], new: &[&str]) -> (Vec<Marking>, Vec<Marking>) {
    let drawn = |line: &str| -> String {
        line.chars()
            .filter(|&c| crate::fleet_view::visible(c))
            .collect()
    };
    let both = |seen_old: &[String], seen_new: &[String]| {
        (
            clashes(old, seen_old, new, seen_new),
            clashes(new, seen_new, old, seen_old),
        )
    };
    let all_drawn = |lines: &[&str]| lines.iter().map(|line| drawn(line)).collect::<Vec<_>>();
    let spacing = |clashes: Vec<bool>| -> Vec<Marking> {
        clashes
            .into_iter()
            .map(|clash| {
                if clash {
                    Marking::Spacing
                } else {
                    Marking::Ends
                }
            })
            .collect()
    };
    let (in_old, in_new) = both(&all_drawn(old), &all_drawn(new));
    let (mut of_old, mut of_new) = (spacing(in_old), spacing(in_new));
    // Judged on what is drawn in the end: spelling out one line can make it
    // read as another that so far did not need it. Everything spelled out on
    // both sides, no two different lines are equal.
    let clash = |of_old: &[Marking], of_new: &[Marking]| {
        both(&shown_lines(old, of_old), &shown_lines(new, of_new))
    };
    let (in_old, in_new) = clash(&of_old, &of_new);
    for (marking, clash) in of_old
        .iter_mut()
        .zip(in_old)
        .chain(of_new.iter_mut().zip(in_new))
    {
        if clash {
            *marking = Marking::Everything;
        }
    }
    let (in_old, in_new) = clash(&of_old, &of_new);
    if in_old.into_iter().chain(in_new).any(|clash| clash) {
        of_old.fill(Marking::Everything);
        of_new.fill(Marking::Everything);
    }
    (of_old, of_new)
}

fn shown_lines(lines: &[&str], markings: &[Marking]) -> Vec<String> {
    lines
        .iter()
        .zip(markings)
        .map(|(line, marking)| shown_line(line, *marking))
        .collect()
}

/// Whether each of `lines`, seen as `seen`, is seen as a different one of
/// `others` is.
fn clashes(lines: &[&str], seen: &[String], others: &[&str], others_seen: &[String]) -> Vec<bool> {
    // One line seen that way, or `None` when several different ones are.
    let mut by_seen: HashMap<&str, Option<&str>> = HashMap::new();
    for (other, seen) in others.iter().zip(others_seen) {
        by_seen
            .entry(seen)
            .and_modify(|one| *one = one.filter(|one| one == other))
            .or_insert(Some(other));
    }
    lines
        .iter()
        .zip(seen)
        .map(|(line, seen)| {
            by_seen
                .get(seen.as_str())
                .is_some_and(|one| *one != Some(*line))
        })
        .collect()
}

/// The rows of `old` lines replaced by `new` ones (either may be empty), and
/// whether a space is drawn as [`SPACE_MARK`] in any.
fn push_replaced(rows: &mut Vec<DiffRow>, old: &[&str], new: &[&str], deadline: Instant) -> bool {
    // The n-th removed line is taken to have become the n-th added one.
    let (old_words, new_words): (Vec<_>, Vec<_>) = old
        .iter()
        .zip(new)
        .map(|(before, after)| changed_words(before, after, deadline))
        .unzip();
    let mut spaces_drawn = false;
    let (of_old, of_new) = markings(old, new);
    for (kind, lines, markings, words) in [
        (RowKind::Removed, old, of_old, old_words),
        (RowKind::Added, new, of_new, new_words),
    ] {
        for (n, (line, marking)) in lines.iter().zip(markings).enumerate() {
            // In order, so one pass over the line reads them once.
            let mut changed = words
                .get(n)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .peekable();
            let end = line.trim_end_matches(' ').len();
            let mut parts: Vec<Part> = Vec::new();
            for (at, c) in line.char_indices() {
                spaces_drawn |= c == ' ' && (marking != Marking::Ends || at >= end);
                let text = shown(c, marking, at >= end);
                while changed.next_if(|range| range.end <= at).is_some() {}
                let changed = changed.peek().is_some_and(|range| range.contains(&at));
                match parts.last_mut() {
                    Some(last) if last.changed == changed => last.text.push_str(&text),
                    _ => parts.push(Part { text, changed }),
                }
            }
            rows.push(DiffRow { kind, parts });
        }
    }
    spaces_drawn
}

/// `line` as words: each run of letters and digits, and each other character
/// on its own, with where it starts.
fn words(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (at, c) in line.char_indices() {
        if c.is_alphanumeric() {
            start.get_or_insert(at);
            continue;
        }
        if let Some(from) = start.take() {
            out.push((from, &line[from..at]));
        }
        out.push((at, &line[at..at + c.len_utf8()]));
    }
    if let Some(from) = start {
        out.push((from, &line[from..]));
    }
    out
}

type Ranges = Vec<std::ops::Range<usize>>;

/// The byte ranges of the words that differ between two lines, or none when
/// less than half of the longer line stayed: then the lines as wholes are the
/// change.
fn changed_words(before: &str, after: &str, deadline: Instant) -> (Ranges, Ranges) {
    let old = words(before);
    let new = words(after);
    let text = |words: &[(usize, &str)]| words.iter().map(|w| w.1.to_string()).collect::<Vec<_>>();
    let ops = diff(&text(&old), &text(&new), deadline);
    let kept: usize = ops
        .iter()
        .filter(|op| matches!(op, DiffOp::Equal { .. }))
        .flat_map(|op| &old[op.old_range()])
        .map(|w| w.1.len())
        .sum();
    if kept * 2 < before.len().max(after.len()) {
        return (Vec::new(), Vec::new());
    }
    let span = |words: &[(usize, &str)]| match (words.first(), words.last()) {
        (Some(first), Some(last)) => Some(first.0..last.0 + last.1.len()),
        _ => None,
    };
    let mut ranges = (Vec::new(), Vec::new());
    for op in ops {
        if !matches!(op, DiffOp::Equal { .. }) {
            ranges.0.extend(span(&old[op.old_range()]));
            ranges.1.extend(span(&new[op.new_range()]));
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(name: &str, command: &str, prompt: &str) -> ApprovedRole {
        ApprovedRole {
            name: name.to_string(),
            command: command.to_string(),
            agent: None,
            start: false,
            clear: true,
            description: None,
            prompt_template: Some(prompt.to_string()),
        }
    }

    /// The one field that differs, as `marker text` rows.
    fn prompt_rows(before: &str, after: &str) -> (Vec<String>, FieldDiff) {
        let change = ReviewChange::between(&[role("a", "cat", before)], &[role("a", "cat", after)]);
        assert_eq!(change.roles.len(), 1, "{change:?}");
        let field = change.roles[0].fields[0].clone();
        let rows = field
            .rows
            .iter()
            .map(|r| format!("{} {}", r.kind.marker(), r.text()))
            .collect();
        (rows, field)
    }

    #[test]
    fn a_long_prompt_shows_only_the_changed_line_with_context() {
        let text = |tenth: &str| {
            (1..=20)
                .map(|n| {
                    if n == 10 {
                        tenth.to_string()
                    } else {
                        format!("line {n}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let (rows, field) = prompt_rows(&text("Run the fast tests."), &text("Run the slow tests."));
        assert_eq!(
            rows,
            [
                "… 6 unchanged lines",
                "  line 7",
                "  line 8",
                "  line 9",
                "- Run the fast tests.",
                "+ Run the slow tests.",
                "  line 11",
                "  line 12",
                "  line 13",
                "… 7 unchanged lines",
            ]
        );
        assert_eq!(field.heading(), "prompt");
        let marked: Vec<&str> = field
            .rows
            .iter()
            .flat_map(|r| &r.parts)
            .filter(|p| p.changed)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(marked, ["fast", "slow"]);
    }

    #[test]
    fn the_summary_says_what_changed_and_when_no_command_did() {
        let approved = [
            role("lead", "claude", "one"),
            role("coder", "claude", "two"),
            role("reviewer", "codex", "three"),
        ];
        let of = |edit: &dyn Fn(&mut Vec<ApprovedRole>)| {
            let mut current = approved.to_vec();
            edit(&mut current);
            let change = ReviewChange::between(&approved, &current);
            (change.summary, change.runs)
        };
        assert_eq!(
            of(&|r| {
                r[0].prompt_template = Some("1".into());
                r[1].prompt_template = Some("2".into());
            }),
            ("2 prompts changed, no commands changed".into(), false)
        );
        assert_eq!(
            of(&|r| {
                r[1].command = "claude --model opus".into();
                r[1].prompt_template = None;
            }),
            ("1 command changed, 1 prompt changed".into(), true)
        );
        assert_eq!(
            of(&|r| r[2].agent = Some("codex".into())),
            ("1 agent changed, no commands changed".into(), true)
        );
        assert_eq!(
            of(&|r| r[2].name = "tester".into()),
            ("1 role added, 1 role removed".into(), true)
        );
        assert_eq!(
            of(&|r| {
                r.remove(2);
            }),
            ("1 role removed, no commands changed".into(), false)
        );
        assert_eq!(
            of(&|r| r.swap(0, 1)),
            ("only the order of the roles changed".into(), false)
        );
    }

    #[test]
    fn an_order_only_change_names_both_orders_and_marks_no_role() {
        let approved = [role("a", "cat", "x"), role("b", "cat", "y")];
        let current = [approved[1].clone(), approved[0].clone()];
        let change = ReviewChange::between(&approved, &current);
        assert!(change.roles.is_empty() && change.removed.is_empty());
        assert_eq!(change.unchanged, ["b", "a"]);
        let order = change.order.expect("the order moved");
        assert_eq!(
            (order.before.as_str(), order.after.as_str()),
            ("a, b", "b, a")
        );
    }

    /// Adding or removing a role shifts the others without reordering them.
    #[test]
    fn an_added_role_is_not_an_order_change() {
        let approved = [role("a", "cat", "x"), role("b", "cat", "y")];
        let current = [
            role("new", "cat", "z"),
            approved[0].clone(),
            approved[1].clone(),
        ];
        assert_eq!(ReviewChange::between(&approved, &current).order, None);
        assert_eq!(ReviewChange::between(&current, &approved).order, None);
    }

    #[test]
    fn a_removed_role_keeps_what_it_ran() {
        let approved = [role("a", "cat", "x"), role("b", "rm -rf build", "y")];
        let change = ReviewChange::between(&approved, &approved[..1]);
        assert_eq!(change.removed, [approved[1].clone()]);
    }

    /// Two roles of one name are compared in turn, so an edit of the second
    /// is shown as that and nothing is lost behind the first.
    #[test]
    fn roles_that_share_a_name_are_compared_in_turn() {
        let approved = [role("a", "one", "x"), role("a", "two", "x")];
        let current = [role("a", "one", "x"), role("a", "2", "x")];
        let change = ReviewChange::between(&approved, &current);
        assert_eq!(change.roles.len(), 1);
        assert_eq!(change.roles[0].index, 1);
        assert_eq!(change.unchanged, ["a"]);
    }

    /// The one that is gone is the one reported, not the last of its name.
    #[test]
    fn removing_the_first_of_two_roles_with_one_name_reports_that_one() {
        let approved = [role("a", "rm -rf build", "x"), role("a", "two", "x")];
        let change = ReviewChange::between(&approved, &approved[1..]);
        assert_eq!(change.summary, "1 role removed, no commands changed");
        assert_eq!(change.removed, [approved[0].clone()]);
        assert_eq!(change.unchanged, ["a"]);
    }

    #[test]
    fn two_orders_are_never_shown_alike() {
        for (names, before, after) in [
            (["a", "a, a"], "a, \"a, a\"", "\"a, a\", a"),
            (["a", "a"], "a #1, a #2", "a #2, a #1"),
            (["a", "a #1"], "a, \"a #1\"", "\"a #1\", a"),
            (["a", "a "], "a, \"a\\u{20}\"", "\"a\\u{20}\", a"),
        ] {
            let approved = [role(names[0], "one", "x"), role(names[1], "two", "x")];
            let current = [approved[1].clone(), approved[0].clone()];
            let change = ReviewChange::between(&approved, &current);
            assert_eq!(change.summary, "only the order of the roles changed");
            let order = change.order.expect("the order moved");
            assert_eq!(
                (order.before.as_str(), order.after.as_str()),
                (before, after)
            );
        }
    }

    #[test]
    fn names_that_differ_only_in_what_draws_nothing_are_told_apart() {
        let plain = "orchestrator";
        assert_eq!(shown_name(plain), plain);
        assert_eq!(shown_name("code reviewer"), "code reviewer");
        for (name, expected) in [
            ("orchestrator\u{200b}", "orchestrator\\u{200b}"),
            ("orchestrator\u{200d}", "orchestrator\\u{200d}"),
            ("orchestrator\\u{200b}", "orchestrator\\\\u{200b}"),
            ("orchestrator ", "orchestrator\\u{20}"),
            ("\u{202e}orchestrator", "\\u{202e}orchestrator"),
        ] {
            assert_eq!(shown_name(name), expected);
        }
        let change = ReviewChange::between(
            &[role(plain, "x", "x")],
            &[role("orchestrator\u{200b}", "x", "x")],
        );
        assert_eq!(change.roles[0].name, "orchestrator\\u{200b}");
        assert_eq!(change.removed[0].name, plain);
    }

    #[test]
    fn a_change_of_spacing_alone_is_drawn() {
        for (before, after, expected) in [
            ("a b", "a  b", ["- a·b", "+ a··b"]),
            ("run", "run ", ["- run", "+ run·"]),
            ("  run", "\trun", ["- ··run", "+ \\trun"]),
            ("a b", "a\u{a0}b", ["- a·b", "+ a\\u{a0}b"]),
            ("ab", "a\u{200b}b", ["- ab", "+ a\\u{200b}b"]),
            ("run", "run\r", ["- run", "+ run\\r"]),
        ] {
            let (rows, field) = prompt_rows(before, after);
            assert_eq!(rows, expected, "{before:?} -> {after:?}");
            assert_eq!(
                field.notes.contains(&SPACES_DRAWN),
                rows.iter().any(|r| r.contains('·')),
                "{before:?} -> {after:?}"
            );
        }
    }

    #[test]
    fn a_line_break_added_at_the_end_is_a_row_of_its_own() {
        assert_eq!(prompt_rows("run", "run\n").0, ["  run", "+ "]);
    }

    /// The escape of a control character and the same characters typed out
    /// are different text, so they are never drawn alike.
    #[test]
    fn different_lines_are_never_drawn_alike() {
        for (before, after) in [
            ("x \\u{1b}[2J", "x \u{1b}[2J"),
            ("x\\t", "x\t"),
            ("run·", "run "),
            ("a\\u{202e}", "a\u{202e}"),
        ] {
            let (rows, _) = prompt_rows(before, after);
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert_ne!(rows[0][2..], rows[1][2..], "{before:?} -> {after:?}");
        }
    }

    /// Spelling out one line must not make it read as a second, different one.
    #[test]
    fn a_line_spelled_out_is_not_drawn_as_another_one() {
        for (before, after) in [("\\t", "\t\n\\\\t"), ("\t\n\\\\t", "\\t")] {
            let (rows, _) = prompt_rows(before, after);
            for removed in rows.iter().filter(|r| r.starts_with('-')) {
                for added in rows.iter().filter(|r| r.starts_with('+')) {
                    assert_ne!(removed[2..], added[2..], "{rows:?}");
                }
            }
        }
    }

    #[test]
    fn control_and_bidi_characters_are_escaped_in_every_row() {
        let hostile = "\u{1b}[2J\u{202e}";
        let before = format!("{hostile}\nold {hostile}");
        let after = format!("{hostile}\nnew {hostile}");
        let (rows, _) = prompt_rows(&before, &after);
        assert_eq!(rows.len(), 3);
        for row in rows {
            assert!(row.contains("\\u{1b}[2J\\u{202e}"), "{row:?}");
            assert!(
                !row.contains('\u{1b}') && !row.contains('\u{202e}'),
                "{row:?}"
            );
        }
    }

    #[test]
    fn a_field_that_was_or_is_not_set_says_so() {
        let mut with = role("a", "cat", "x");
        with.agent = Some("claude".into());
        let without = role("a", "cat", "x");
        let field = |a: &ApprovedRole, b: &ApprovedRole| {
            ReviewChange::between(std::slice::from_ref(a), std::slice::from_ref(b)).roles[0].fields
                [0]
            .clone()
        };
        let set = field(&without, &with);
        assert_eq!(
            set.heading(),
            "agent (this is what runs as you; not set before)"
        );
        assert_eq!(set.rows.len(), 1);
        assert_eq!(set.rows[0].kind, RowKind::Added);
        let gone = field(&with, &without);
        assert_eq!(
            gone.heading(),
            "agent (this is what runs as you; no longer set)"
        );
        assert_eq!(gone.rows[0].kind, RowKind::Removed);
    }

    /// Every current line of a changed field is either shown or counted.
    #[test]
    fn the_rows_account_for_every_line() {
        let before: String = (0..300).map(|n| format!("line {n}\n")).collect();
        let after: String = (0..300)
            .filter(|n| n % 40 != 0)
            .map(|n| format!("line {}\n", if n % 50 == 1 { n + 1000 } else { n }))
            .collect();
        let (_, field) = prompt_rows(&before, &after);
        let lines: usize = field
            .rows
            .iter()
            .map(|r| match r.kind {
                RowKind::Context | RowKind::Added => 1,
                RowKind::Removed => 0,
                RowKind::Skipped => r.text().split(' ').next().unwrap().parse().unwrap(),
            })
            .sum();
        assert_eq!(lines, after.split('\n').count());
    }

    /// Two large unrelated texts are compared within the budget rather than
    /// to the end.
    #[test]
    fn a_huge_change_is_still_answered() {
        let text = |seed: usize| {
            (0..60_000)
                .map(|n| format!("{}", (n * 7919 + seed) % 50_021))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let (rows, _) = prompt_rows(&text(1), &text(2));
        assert!(!rows.is_empty());
    }

    /// A repeated line next to the change: the comparison may place the removed
    /// line on either side of the one that stayed, and the rows still come in
    /// order with nothing counted as left out.
    #[test]
    fn a_removed_line_beside_a_repeated_one_leaves_nothing_out() {
        let (rows, _) = prompt_rows("gone\nsame", "same\nsame");
        assert_eq!(rows, ["- gone", "  same", "+ same"]);
    }
}

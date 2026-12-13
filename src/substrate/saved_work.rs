//! PRD #2662 M5b: where the work of an agent in Substrate is kept on the
//! deck's machine: refs of the project's own repository, under
//! `refs/dot-agent-deck/substrate/<pane>/`.
//!
//! What comes back was written by the agent, or by a host that is no longer
//! the deck's, so it is checked before git is told anything of it: a branch's
//! name is one git takes ([`branch_name_ok`]), the refs written are named here
//! and are under the agent's prefix ([`Refs`]), git checks each object, only
//! the refs the answer announces are read from its bundle, and a commit the
//! answer says the deck has already must be one it does. The refs a save
//! means to move, it moves in one transaction, and a save that fails loses
//! no commit the one before it kept; a name in the way of a new branch may
//! have moved to `replaced/<commit>` by then ([`set`]).
//! Nothing here touches the person's branches, work tree or index.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use super::work::{Ran, git_dir, read, run_git};
use crate::agent_link::frame::{BUNDLE_BRANCHES, BUNDLE_DETACHED, BUNDLE_UNCOMMITTED, Returned};

/// The refs the deck keeps agents' work under.
pub const ROOT: &str = "refs/dot-agent-deck/substrate/";

/// The ref, under an agent's own, of its uncommitted changes.
pub const WIP: &str = "wip";

/// Where, under an agent's own, the last commit of a branch goes that another
/// branch's name is in the way of ([`set`]), each under its commit's name.
const REPLACED: &str = "replaced";

/// The ref, under an agent's own, by which its first save claims the prefix
/// ([`keep_within`]): created in the same transaction as the work's refs,
/// and only where no ref of that name is, so of two saves that chose one
/// empty prefix the one that writes second writes nothing there.
const CLAIM: &str = "claimed";

/// How many times a first save tries to claim a prefix before it gives up,
/// each found taken, or locked while still empty, between its choice and its
/// write.
const CLAIM_TRIES: usize = 10;

/// How much longer each try waits than the one before it, after git could
/// not lock a ref in the still-empty prefix it chose ([`claim`]): about
/// 2.75 s over [`CLAIM_TRIES`]. That is a retry policy, not a bound on how
/// long another git process can hold a lock: a lock held longer, or a stale
/// one, ends the save with git's error.
const CLAIM_BACKOFF: std::time::Duration = std::time::Duration::from_millis(50);

/// The most branches one answer may name.
const MAX_BRANCHES: usize = 1000;

/// The longest name of a branch, in bytes: past what a file system takes for
/// most repositories, and short enough for every git command here.
const MAX_NAME: usize = 1000;

/// How long reading a bundle into the repository may take.
const FETCH_LIMIT: Duration = Duration::from_secs(300);

/// How long moving the refs may take.
const REFS_LIMIT: Duration = Duration::from_secs(60);

/// One ref of an agent's work.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SavedRef {
    pub name: String,
    pub commit: String,
}

/// `pane` as one part of a ref's name.
fn key(pane: &str) -> String {
    let key: String = pane
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    if key.is_empty() { "agent".into() } else { key }
}

/// The prefix for the work of a new agent in `pane`: the pane's, or with a
/// number while an earlier agent's work is there. Pane ids start over with
/// the daemon, and the next agent's work must not replace what the last one
/// left. Nothing is reserved here: two saves can choose the same prefix, and
/// [`keep_within`]'s claim decides which one keeps it.
pub fn prefix_for(repo: &Path, pane: &str) -> Result<String, String> {
    let key = key(pane);
    for n in 1u32.. {
        let prefix = match n {
            1 => format!("{ROOT}{key}/"),
            n => format!("{ROOT}{key}-{n}/"),
        };
        if list(repo, &prefix)?.is_empty() {
            return Ok(prefix);
        }
    }
    unreachable!("the loop only ends by returning")
}

/// The refs under `prefix`.
pub fn list(repo: &Path, prefix: &str) -> Result<Vec<SavedRef>, String> {
    let refs = read(
        repo,
        &["for-each-ref", "--format=%(objectname) %(refname)", prefix],
    )?
    .ok_or_else(|| format!("{} cannot be read as a git repository", repo.display()))?;
    Ok(refs
        .lines()
        .filter_map(|line| {
            let (commit, name) = line.split_once(' ')?;
            Some(SavedRef {
                name: name.to_string(),
                commit: commit.to_string(),
            })
        })
        .collect())
}

/// What a return needs before it asks the agent's host (audit A24-4): where
/// the agent's work is kept (`had`, or a name of its own for `pane`), the
/// commits kept there, and a file for the answer ([`scratch_file`]). Every
/// git command of it runs under `bound`, so it ends with the pane and by the
/// bound's deadline.
pub fn prepare(
    repo: &Path,
    pane: &str,
    had: Option<String>,
    bound: &super::work::Bound,
) -> Result<(String, Vec<String>, tempfile::NamedTempFile), String> {
    super::work::within(bound, || {
        let prefix = match had {
            Some(prefix) => prefix,
            None => prefix_for(repo, pane)?,
        };
        let have = list(repo, &prefix)?
            .into_iter()
            .map(|saved| saved.commit)
            .collect();
        let scratch = scratch_file(repo)?;
        Ok((prefix, have, scratch))
    })
}

/// What a file of [`scratch_file`] is named.
const SCRATCH: &str = "dot-agent-deck-return-";

/// How old a file of an earlier daemon's is before it is taken for left over.
const LEFT_OVER: Duration = Duration::from_secs(24 * 3600);

/// A file for work on its way into the repository at `repo`, in its git
/// folder: the disk the work ends up on, where the system's own folder for
/// such files is often memory.
pub fn scratch_file(repo: &Path) -> Result<tempfile::NamedTempFile, String> {
    let dir = git_dir(repo)?;
    // A daemon that was killed leaves its file behind.
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(SCRATCH);
        let age = entry.metadata().and_then(|m| m.modified()).ok();
        let old = age
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > LEFT_OVER);
        if ours && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    tempfile::Builder::new()
        .prefix(SCRATCH)
        .tempfile_in(&dir)
        .map_err(|e| {
            format!(
                "it cannot be kept on the deck's machine: {}: {e}",
                dir.display()
            )
        })
}

/// Where a branch is kept, under an agent's prefix: its own name, or beside
/// the deck's own names there.
fn branch_ref(branch: &str) -> String {
    match branch.split('/').next() {
        Some(WIP | REPLACED | CLAIM | "HEAD" | "heads") => format!("heads/{branch}"),
        _ => branch.to_string(),
    }
}

/// Whether git takes `name` for a branch: the rules of `git check-ref-format
/// --branch`, without the `@{-1}` spellings it expands. A name is checked
/// here before it is part of anything git is given, since a NUL in it would
/// end a command of `git update-ref --stdin -z` and begin another, and a
/// colon would give a fetch a destination.
pub(crate) fn branch_name_ok(name: &str) -> bool {
    let character_ok = |c: char| {
        !c.is_ascii_control() && !matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    };
    let part_ok = |part: &str| {
        // An empty part is a slash at an end, or two in a row.
        !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock")
    };
    name.len() <= MAX_NAME
        && !name.starts_with('-')
        && name != "HEAD"
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && name.chars().all(character_ok)
        && name.split('/').all(part_ok)
}

/// The commands of one `git update-ref --stdin -z`, each for a ref under one
/// agent's prefix: the only way this module writes a ref.
struct Refs<'a> {
    prefix: &'a str,
    commands: Vec<u8>,
}

impl<'a> Refs<'a> {
    fn new(prefix: &'a str) -> Self {
        Self {
            prefix,
            commands: Vec::new(),
        }
    }

    /// Add the command `verb` for ref `name`, with its `values`; refused
    /// unless the ref is under the prefix and nothing in the command ends it
    /// early.
    fn add(&mut self, verb: &str, name: &str, values: &[&str]) -> Result<(), String> {
        let agent = self.prefix.strip_prefix(ROOT).and_then(|rest| {
            let agent = rest.strip_suffix('/')?;
            (!agent.contains('/')).then_some(agent)
        });
        let under = name.strip_prefix(self.prefix);
        if !agent.is_some_and(branch_name_ok) || !under.is_some_and(branch_or_head) {
            return Err(format!(
                "the deck keeps an agent's work under {ROOT}, and {name:?} is not there"
            ));
        }
        if !values.iter().all(|value| is_commit(value)) {
            return Err("the agent's host named something that is not a commit".into());
        }
        self.commands
            .extend(format!("{verb} {name}\0").into_bytes());
        for value in values {
            self.commands.extend(format!("{value}\0").into_bytes());
        }
        // An update ends with the value the ref has now, which is not asked.
        if verb == "update" {
            self.commands.push(0);
        }
        Ok(())
    }

    fn update(&mut self, name: &str, commit: &str) -> Result<(), String> {
        self.add("update", name, &[commit])
    }

    /// Create `name` at `commit`; the whole transaction fails when a ref of
    /// that name is there.
    fn create(&mut self, name: &str, commit: &str) -> Result<(), String> {
        self.add("create", name, &[commit])
    }

    fn delete(&mut self, old: &SavedRef) -> Result<(), String> {
        self.add("delete", &old.name, &[&old.commit])
    }

    /// Move them all, or none.
    fn commit(self, repo: &Path) -> Result<(), String> {
        if self.commands.is_empty() {
            return Ok(());
        }
        let args = [
            // A ref's earlier values stay readable (`git reflog`).
            "-c",
            "core.logAllRefUpdates=always",
            "update-ref",
            "-m",
            "DOT Deck: an agent's work",
            "--no-deref",
            "--stdin",
            "-z",
        ];
        done(repo, &args, stdin_of(&self.commands)?, REFS_LIMIT)
    }
}

/// A name under an agent's prefix: a branch's, or the deck's own `HEAD`.
fn branch_or_head(name: &str) -> bool {
    name == "HEAD" || branch_name_ok(name)
}

fn is_commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The most git objects one return may bring: what git reads back is
/// bounded by its count as well as its packed bytes, which a pack of small
/// objects says little about. A pack of a million small objects took git
/// 1.5 s and 144 MB on a developer's machine (`docs/develop/agent-link.md`),
/// far inside [`IMPORT_LIMIT`].
pub const MAX_OBJECTS: u32 = 1_000_000;

/// The longest one return may take to be read into the repository, all of
/// its git commands together, from when it has arrived (review R24-3).
pub const IMPORT_LIMIT: Duration = Duration::from_secs(300);

/// Audit A22-6, A23-4: what git may keep in memory while it reads a return
/// in, set on `index-pack` and the bundle `fetch`. One thread resolves the
/// deltas, with a 16 MiB cache of their bases, and a blob over 32 MiB that is
/// not a delta is streamed rather than read whole. Measured in
/// `docs/develop/agent-link.md`. A single delta that expands into a large
/// object is not bounded by these; on Linux, `checkout.import_memory` bounds
/// it ([`Limits::memory`], audit A25-2).
pub const IMPORT_MEMORY: [&str; 6] = [
    "-c",
    "pack.threads=1",
    "-c",
    "core.deltaBaseCacheLimit=16m",
    "-c",
    "core.bigFileThreshold=32m",
];

/// What one return may bring into the repository.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Its pack's bytes (`checkout.max_bundle`).
    pub bytes: u64,
    pub objects: u32,
    /// The most memory git may take for it, `checkout.import_memory`; `None`
    /// for no limit.
    pub memory: Option<u64>,
}

/// Where a save kept an agent's work, and what is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The prefix the work is under; `None` when a first save had nothing to
    /// write, so it claimed none.
    pub prefix: Option<String>,
    /// The refs under it, the claim left out.
    pub refs: Vec<SavedRef>,
}

/// Which prefix a save writes under ([`keep_within`]).
#[derive(Debug, Clone, Copy)]
pub enum Place<'a> {
    /// The agent's own, which an earlier save of its claimed.
    Own(&'a str),
    /// One [`prefix_for`] chose for pane `pane`'s first save: claimed by
    /// this save, or, when another took it since, the next one free.
    /// `seed` is the commit of the project the agent was sent, which its
    /// claim points at ([`claim_commit`]).
    First {
        prefix: &'a str,
        pane: &'a str,
        seed: &'a str,
    },
}

/// [`keep`], with what is read into the repository within `limits`: a pack
/// of more objects is refused before git reads it, one of more bytes by git
/// itself (`index-pack --max-input-size`), and on Linux one that needs more
/// memory than `limits.memory` when git runs out of it.
pub fn keep_within(
    repo: &Path,
    prefix: &str,
    returned: &Returned,
    bundle: Option<&Path>,
    have: &[String],
    limits: Limits,
) -> Result<Vec<SavedRef>, String> {
    keep_in(repo, Place::Own(prefix), returned, bundle, have, limits).map(|saved| saved.refs)
}

/// [`keep_within`] at `place`. A first save claims its prefix in the
/// transaction that writes its refs (Qodo, PR #2732): two decks whose agents
/// share a pane id can choose the same empty prefix before either writes,
/// and the one that writes second finds it claimed and moves to the next
/// free one, so neither moves or deletes the other's refs.
pub fn keep_at(
    repo: &Path,
    place: Place<'_>,
    returned: &Returned,
    bundle: Option<&Path>,
    have: &[String],
    limits: Limits,
) -> Result<Saved, String> {
    keep_in(repo, place, returned, bundle, have, limits)
}

/// The refs under `prefix` as a person reads them: the claim is the deck's
/// own.
fn shown(repo: &Path, prefix: &str) -> Result<Vec<SavedRef>, String> {
    let claim = format!("{prefix}{CLAIM}");
    Ok(list(repo, prefix)?
        .into_iter()
        .filter(|r| r.name != claim)
        .collect())
}

/// Keep what `returned` says, with its `bundle`, under `prefix` in `repo`;
/// `have` is what the host was told the deck has. Answers the refs then
/// there. A branch the agent deleted stays.
pub fn keep(
    repo: &Path,
    prefix: &str,
    returned: &Returned,
    bundle: Option<&Path>,
    have: &[String],
) -> Result<Vec<SavedRef>, String> {
    let limits = Limits {
        bytes: u64::MAX,
        objects: MAX_OBJECTS,
        memory: None,
    };
    keep_in(repo, Place::Own(prefix), returned, bundle, have, limits).map(|saved| saved.refs)
}

/// [`keep`] at `place`, under `limits`. The work is read into the repository
/// once; a first save whose prefix another claimed meanwhile writes its refs
/// under the next free one.
fn keep_in(
    repo: &Path,
    place: Place<'_>,
    returned: &Returned,
    bundle: Option<&Path>,
    have: &[String],
    limits: Limits,
) -> Result<Saved, String> {
    if returned.branches.len() > MAX_BRANCHES {
        return Err(format!(
            "the agent's project has over {MAX_BRANCHES} branches"
        ));
    }
    let mut named = HashSet::new();
    for branch in &returned.branches {
        if !branch_name_ok(&branch.name) {
            let shown: String = branch.name.chars().take(60).collect();
            return Err(format!(
                "the agent's host sent a branch name git does not take: {shown:?}"
            ));
        }
        if !named.insert(branch.name.as_str()) {
            return Err("the agent's host sent one branch name twice".into());
        }
    }
    let refs = returned.refs();
    if !refs.iter().all(|(_, commit)| is_commit(commit)) {
        return Err("the agent's host named something that is not a commit".into());
    }
    let bundled = match bundle {
        Some(bundle) => {
            // Audit A22-6, A23-4, review R25-3: a few bundles read in at
            // once, daemon-wide, and a return with none waits for none of
            // them. The wait ends with the pane and by the deadline of the
            // bound this runs under.
            let _slot = super::work::IMPORTS.take()?;
            take(repo, &refs, bundle, limits)?
        }
        None => HashSet::new(),
    };
    let have: Vec<&str> = have.iter().map(String::as_str).collect();
    for (name, commit) in &refs {
        if !bundled.contains(name) && !has(repo, commit, &have)? {
            return Err(format!(
                "the agent's host left out commit {}, which the deck does not have",
                commit.chars().take(12).collect::<String>()
            ));
        }
    }
    let under: Vec<(String, &str)> = refs
        .iter()
        .map(|(name, commit)| {
            let under = match name.as_str() {
                BUNDLE_UNCOMMITTED => WIP.to_string(),
                BUNDLE_DETACHED => "HEAD".to_string(),
                name => branch_ref(name.strip_prefix(BUNDLE_BRANCHES).unwrap_or(name)),
            };
            (under, *commit)
        })
        .collect();
    let wanted_at = |prefix: &str| -> HashMap<String, &str> {
        under
            .iter()
            .map(|(name, commit)| (format!("{prefix}{name}"), *commit))
            .collect()
    };
    let left_out = returned.uncommitted_too_large;
    let (mut prefix, pane, seed) = match place {
        Place::Own(prefix) => {
            set(repo, prefix, &wanted_at(prefix), left_out)?;
            return Ok(Saved {
                prefix: Some(prefix.to_string()),
                refs: shown(repo, prefix)?,
            });
        }
        // Nothing to write claims nothing.
        Place::First { .. } if under.is_empty() => {
            return Ok(Saved {
                prefix: None,
                refs: Vec::new(),
            });
        }
        Place::First { prefix, pane, seed } => (prefix.to_string(), pane, seed),
    };
    let mut busy = None;
    for attempt in 1..=CLAIM_TRIES {
        match claim(repo, &prefix, &wanted_at(&prefix), seed) {
            Ok(()) => {
                let refs = shown(repo, &prefix)?;
                return Ok(Saved {
                    prefix: Some(prefix),
                    refs,
                });
            }
            // Review RQ2-4: a lock that held an earlier try is not why the
            // last one failed.
            Err(Claim::Taken) => {
                busy = None;
                prefix = prefix_for(repo, pane)?;
            }
            // Git could not lock a ref there while the prefix was empty
            // (Qodo, PR #2732): perhaps another save mid-transaction, perhaps
            // a stale lock. Wait, and ask again which prefix is free.
            Err(Claim::Busy(why)) => {
                busy = Some(why);
                std::thread::sleep(CLAIM_BACKOFF * attempt as u32);
                prefix = prefix_for(repo, pane)?;
            }
            Err(Claim::Failed(why)) => return Err(why),
        }
    }
    Err(busy.unwrap_or_else(|| {
        format!(
            "another save took each place the deck chose for this agent's work, {CLAIM_TRIES} \
             times"
        )
    }))
}

/// Why a first save's [`claim`] did not write.
enum Claim {
    /// Another save claimed the prefix: nothing of this one is there.
    Taken,
    /// Git could not lock a ref there while the prefix was still empty,
    /// git's words: another save may hold it and yet claim the prefix, or
    /// the lock may be stale.
    Busy(String),
    Failed(String),
}

/// Whether git's `why` says it could not lock a ref.
fn locked(why: &str) -> bool {
    why.contains("cannot lock ref")
}

/// The commit a first save's claim points at: `seed`, the commit of the
/// project the agent was sent, which the person's repository had when the
/// agent started (audit AQ2-1). It is not the commit of the agent's
/// uncommitted changes (audit AQ-3), which a later save drops once they are
/// committed or gone and the claim would otherwise keep for good, and it does
/// not depend on what the save brings back, which can be uncommitted changes
/// on no commit at all.
///
/// The plan keeps the seed's name, not a ref to it, so the repository can
/// lose it before the first save arrives (history rewritten, then pruned).
/// The claim then points at [`empty_commit`], which holds no files and no
/// history: not at a branch or a commit the save brings, which the claim
/// would keep after a later save drops it (audit AQ3-2).
fn claim_commit(repo: &Path, seed: &str) -> Result<String, String> {
    if is_commit(seed)
        && let Some(seed) = read(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{seed}^{{commit}}"),
            ],
        )?
        .map(|commit| commit.trim().to_string())
        .filter(|commit| is_commit(commit))
    {
        return Ok(seed);
    }
    empty_commit(repo)
}

/// A commit of the deck's own in `repo`, with no parent and no files, for a
/// claim with no seed to point at ([`claim_commit`]). Its author, time and
/// message are fixed, so every such claim in one repository is the same
/// commit.
fn empty_commit(repo: &Path) -> Result<String, String> {
    let tree = write_object(repo, "tree", b"")?;
    let who = "DOT Deck <dot-agent-deck@localhost> 0 +0000";
    let commit = format!(
        "tree {tree}\nauthor {who}\ncommitter {who}\n\nDOT Deck: an agent's place for its work\n"
    );
    write_object(repo, "commit", commit.as_bytes())
}

/// Write `bytes` into `repo` as an object of `kind`, checked by git: its
/// name.
fn write_object(repo: &Path, kind: &str, bytes: &[u8]) -> Result<String, String> {
    let mut out = Vec::new();
    match run_git(
        repo,
        &["hash-object", "-t", kind, "-w", "--stdin"],
        stdin_of(bytes)?,
        &mut out,
        1 << 10,
        REFS_LIMIT,
    )? {
        Ran::Done { ok: true, .. } => {
            let name = String::from_utf8_lossy(&out).trim().to_string();
            if is_commit(&name) {
                Ok(name)
            } else {
                Err(format!("git named the deck's {kind} {name:?}"))
            }
        }
        Ran::Done { stderr, .. } => Err(format!("git could not keep the agent's work: {stderr}")),
        Ran::TooLarge => Err("git said too much".into()),
    }
}

/// Write a first save's refs (`wanted`) under `prefix`, which was empty
/// when this save chose it, with [`CLAIM`], in one transaction of
/// create-only commands: when the prefix holds refs by then, or the
/// transaction fails and it does, another save claimed it, and nothing of
/// this one is there.
fn claim(
    repo: &Path,
    prefix: &str,
    wanted: &HashMap<String, &str>,
    seed: &str,
) -> Result<(), Claim> {
    if !list(repo, prefix).map_err(Claim::Failed)?.is_empty() {
        return Err(Claim::Taken);
    }
    let mut refs = Refs::new(prefix);
    let at = claim_commit(repo, seed).map_err(Claim::Failed)?;
    refs.create(&format!("{prefix}{CLAIM}"), &at)
        .map_err(Claim::Failed)?;
    let mut names: Vec<&String> = wanted.keys().collect();
    names.sort();
    for name in names {
        refs.create(name, wanted[name]).map_err(Claim::Failed)?;
    }
    refs.commit(repo).map_err(|why| match list(repo, prefix) {
        Ok(there) if !there.is_empty() => Claim::Taken,
        Ok(_) if locked(&why) => Claim::Busy(why),
        _ => Claim::Failed(why),
    })
}

/// Read `bundle` into the repository, without naming anything in it: the
/// names of `refs` it held.
fn take(
    repo: &Path,
    refs: &[(String, &str)],
    bundle: &Path,
    limits: Limits,
) -> Result<HashSet<String>, String> {
    let path = bundle.to_string_lossy().into_owned();
    let heads = read(repo, &["bundle", "list-heads", &path])?
        .ok_or("the agent's host sent something that is not a git bundle")?;
    let named: HashMap<&str, &str> = refs.iter().map(|(n, c)| (n.as_str(), *c)).collect();
    let mut held = HashSet::new();
    for line in heads.lines() {
        let (commit, name) = line.split_once(' ').unwrap_or((line, ""));
        if named.get(name) != Some(&commit) {
            return Err("the agent's host sent commits it did not announce".into());
        }
        held.insert(name.to_string());
    }
    check_objects(repo, bundle, limits)?;
    fetch(repo, &path, &held, limits.memory)?;
    Ok(held)
}

/// Fetch `names` from the bundle at `path` into `repo`, under `memory`. It
/// reads nothing new from a bundle [`check_objects`] read in: it answers
/// whether all its commits build on is here. Git runs `index-pack` for it,
/// a process of its own (audit A27-1). Hooks are off, as in every git
/// command of the deck's (`crate::git_env`), and each name is one `keep`
/// checked.
fn fetch(
    repo: &Path,
    path: &str,
    names: &HashSet<String>,
    memory: Option<u64>,
) -> Result<(), String> {
    let mut args = IMPORT_MEMORY.to_vec();
    args.extend([
        "-c",
        "fetch.fsckObjects=true",
        "-c",
        "fetch.writeCommitGraph=false",
        "-c",
        "protocol.file.allow=always",
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-prune",
        "--no-write-fetch-head",
        "--no-recurse-submodules",
        "--no-auto-maintenance",
        path,
    ]);
    args.extend(names.iter().map(String::as_str));
    import(repo, &args, std::process::Stdio::null(), memory)
}

/// Add the objects of `bundle` to the repository, each one checked by git; one
/// it finds malformed keeps all of them out. Not left to `git fetch`, which
/// reads a bundle without checking its objects before git 2.46, whatever
/// `fetch.fsckObjects` says. A pack past `limits` is refused.
fn check_objects(repo: &Path, bundle: &Path, limits: Limits) -> Result<(), String> {
    use std::io::{BufRead as _, Read as _, Seek as _};
    let failed = |e: std::io::Error| format!("the agent's work could not be read back: {e}");
    let mut file = std::io::BufReader::new(std::fs::File::open(bundle).map_err(failed)?);
    // Its refs end with an empty line, and the pack follows.
    let mut line = Vec::new();
    let mut pack = 0u64;
    while line != b"\n" {
        line.clear();
        let read = file.read_until(b'\n', &mut line).map_err(failed)?;
        if read == 0 {
            return Err("the agent's host sent something that is not a git bundle".into());
        }
        pack += read as u64;
    }
    // The child reads from where this handle is.
    let mut file = file.into_inner();
    file.seek(std::io::SeekFrom::Start(pack)).map_err(failed)?;
    // A pack begins with `PACK`, its version and how many objects it has.
    let mut header = [0u8; 12];
    file.read_exact(&mut header).map_err(failed)?;
    if &header[..4] != b"PACK" {
        return Err("the agent's host sent something that is not a git bundle".into());
    }
    let objects = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
    if objects > limits.objects {
        return Err(format!(
            "the agent's work is {objects} git objects, more than the {} the deck reads back \
             at once",
            limits.objects
        ));
    }
    file.seek(std::io::SeekFrom::Start(pack)).map_err(failed)?;
    let most = format!("--max-input-size={}", limits.bytes);
    let mut args = IMPORT_MEMORY.to_vec();
    args.extend([
        "index-pack",
        "--stdin",
        "--threads=1",
        "--fix-thin",
        // Old commits of real projects have these, and they harm nothing.
        "--strict=zeroPaddedFilemode=ignore,badTimezone=ignore,missingSpaceBeforeDate=ignore",
    ]);
    if limits.bytes < u64::MAX {
        args.push(&most);
    }
    import(repo, &args, file.into(), limits.memory).map_err(|why| {
        if why.contains("maximum allowed size") {
            format!(
                "the agent's work is over the limit of {} (checkout.max_bundle)",
                super::work::mib(limits.bytes)
            )
        } else {
            why
        }
    })
}

/// Whether the repository has `commit` and all it builds on: it is one of
/// `have`, or one of them builds on it.
fn has(repo: &Path, commit: &str, have: &[&str]) -> Result<bool, String> {
    if have.contains(&commit) {
        return Ok(true);
    }
    let mut args = vec!["rev-list", "--max-count=1", commit, "--not"];
    // One that is gone from here (its ref deleted and collected) says
    // nothing about what is.
    for known in have {
        if read(repo, &["cat-file", "-e", &format!("{known}^{{commit}}")])?.is_some() {
            args.push(known);
        }
    }
    Ok(read(repo, &args)?.is_some_and(|missing| missing.is_empty()))
}

/// Make the refs under `prefix` say `wanted`, in one transaction, so a save
/// that fails there moves none of them. The uncommitted changes' ref goes
/// when there are none any more, unless they were `left_out`.
///
/// A branch `a` the agent deleted is in the way of its new `a/b`, and the
/// other way round: git keeps no two such refs, and does not trade one for the
/// other in one transaction. So the old one is moved first, in a transaction
/// of its own, to [`REPLACED`]`/<its commit>`, where it stays unless what is
/// wanted builds on it: a save that fails after that keeps the commit under
/// that name, not its old one (audit A23-5).
fn set(
    repo: &Path,
    prefix: &str,
    wanted: &HashMap<String, &str>,
    left_out: bool,
) -> Result<(), String> {
    let now = list(repo, prefix)?;
    let wip = format!("{prefix}{WIP}");
    let replaced = format!("{prefix}{REPLACED}/");
    let in_the_way = |old: &str| {
        wanted.keys().any(|new| {
            new.strip_prefix(old).is_some_and(|r| r.starts_with('/'))
                || old
                    .strip_prefix(new.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    };
    let mut aside = Refs::new(prefix);
    let mut moved = Vec::new();
    for old in now.iter().filter(|old| in_the_way(&old.name)) {
        let to = SavedRef {
            name: format!("{replaced}{}", old.commit),
            commit: old.commit.clone(),
        };
        aside.delete(old)?;
        if !now.contains(&to) && !moved.contains(&to) {
            aside.update(&to.name, &to.commit)?;
            moved.push(to);
        }
    }
    aside.commit(repo)?;

    let mut refs = Refs::new(prefix);
    if !left_out
        && !wanted.contains_key(&wip)
        && let Some(old) = now.iter().find(|old| old.name == wip)
    {
        refs.delete(old)?;
    }
    for (name, commit) in wanted {
        let there = |old: &SavedRef| old.name == *name && old.commit == *commit;
        if !now.iter().any(there) {
            refs.update(name, commit)?;
        }
    }
    let commits: Vec<&str> = wanted.values().copied().collect();
    for old in &moved {
        if has(repo, &old.commit, &commits)? {
            refs.delete(old)?;
        }
    }
    refs.commit(repo)
}

/// `bytes` as a git command's stdin.
fn stdin_of(bytes: &[u8]) -> Result<std::process::Stdio, String> {
    use std::io::{Seek as _, Write as _};
    let mut file = tempfile::tempfile().map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|()| file.rewind())
        .map_err(|e| e.to_string())?;
    Ok(file.into())
}

/// Run one of the git commands that read a return into the repository, in
/// `repo`, with `stdin`, under `memory` ([`Limits::memory`]). One that the
/// setting stopped says so, and names it ([`import_failed`]).
fn import(
    repo: &Path,
    args: &[&str],
    stdin: std::process::Stdio,
    memory: Option<u64>,
) -> Result<(), String> {
    let ran = super::work::run_git_in_memory(
        repo,
        args,
        stdin,
        &mut std::io::sink(),
        1 << 20,
        FETCH_LIMIT,
        memory,
    )?;
    match ran {
        Ran::Done { ok: true, .. } => Ok(()),
        Ran::Done {
            stderr,
            memory: held,
            ..
        } => Err(import_failed(&stderr, held, memory)),
        Ran::TooLarge => Err("git said too much".into()),
    }
}

/// Why a git command reading a return in failed, from its `stderr`, what
/// the deck's memory limit did to it (`held`), and that limit, `memory`.
/// The setting is named only where it could have caused the failure (audit
/// A26-4, review R26-1): the deck's watch stopped git past it, or git ran
/// out of memory while the setting was the limit on each of its processes.
/// An allocation that failed under no limit of the deck's, or under a lower
/// one the daemon was started with, is git's own words. A watch that
/// stopped git because it could not read git's memory says so, without the
/// setting (audit A27-2).
fn import_failed(stderr: &str, held: super::work::Memory, memory: Option<u64>) -> String {
    // Raising the setting does not help here (audit A27-2).
    if let Some(why) = held.unmeasured {
        return format!(
            "the deck could not read how much memory git was using to read the agent's work \
             back, so it stopped git and the work is not saved: {why}"
        );
    }
    let raise = "raise checkout.import_memory, or set it to 0 for no limit";
    match (memory, held.stopped_at) {
        (Some(most), Some(used)) => format!(
            "reading the agent's work back took {} of memory on the deck's machine, past the {} \
             that checkout.import_memory allows, so git was stopped and the work is not saved: \
             {raise}",
            super::work::mib(used),
            super::work::mib(most)
        ),
        (Some(most), None) if held.per_process && out_of_memory(stderr) => format!(
            "git ran out of memory reading the agent's work back under the {} that \
             checkout.import_memory allows each git process, so it is not saved: {raise} ({})",
            super::work::mib(most),
            stderr
        ),
        _ => format!("git could not keep the agent's work: {stderr}"),
    }
}

/// Whether git's `stderr` says it ran out of memory: what git and zlib say
/// when an allocation fails, in any case.
fn out_of_memory(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    stderr.contains("out of memory") || stderr.contains("cannot allocate memory")
}

/// Run git in `repo` for what it does, with `stdin`.
fn done(
    repo: &Path,
    args: &[&str],
    stdin: std::process::Stdio,
    limit: Duration,
) -> Result<(), String> {
    match run_git(repo, args, stdin, &mut std::io::sink(), 1 << 20, limit)? {
        Ran::Done { ok: true, .. } => Ok(()),
        Ran::Done { stderr, .. } => Err(format!("git could not keep the agent's work: {stderr}")),
        Ran::TooLarge => Err("git said too much".into()),
    }
}

/// `at` (Unix seconds) as the deck's machine shows it: the time, with its
/// day when that is not today.
pub fn clock(at: u64) -> String {
    use chrono::TimeZone as _;
    let at = i64::try_from(at).unwrap_or_default();
    let Some(at) = chrono::Local.timestamp_opt(at, 0).single() else {
        return "an unknown time".into();
    };
    let today = at.date_naive() == chrono::Local::now().date_naive();
    let format = if today { "%H:%M" } else { "%Y-%m-%d %H:%M" };
    at.format(format).to_string()
}

/// How long ago `last` (Unix seconds) was, in a few characters.
pub fn ago(last: u64, now: u64) -> String {
    let secs = now.saturating_sub(last);
    match secs {
        0..=59 => format!("{secs}s ago"),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    /// Scenario: Git and the deck are asked about the same branch names, among them every character below 128 at the start, in the middle and at the end of one. They give the same answer for each, so the deck refuses nothing git lets an agent name a branch, and takes nothing git would not.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_the_deck_takes_the_branch_names_git_takes() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let mut names: Vec<String> = [
            "main",
            "feature/x",
            "a+b",
            "+a",
            "a@b",
            "@",
            "a@",
            "é/ü",
            "a.b",
            "a.locks",
            "HEAD/a",
            "a/HEAD",
            "HEAD",
            "a/-b",
            "-a",
            "a..b",
            "a@{b",
            "@{",
            "a.lock",
            "a.lock/b",
            "a/.b",
            "a//b",
            "/a",
            "a/",
            "a.",
            "a/b.",
            "a./b",
        ]
        .map(String::from)
        .to_vec();
        // A NUL cannot be in a program's argument: `work_002_a_branch_name_…`
        // has it.
        for c in (1..128u8).map(char::from) {
            names.extend([format!("{c}a"), format!("a{c}a"), format!("a{c}")]);
        }
        for name in names {
            let out = crate::git_env::git_at(scratch.path())
                .args(["check-ref-format", "--branch", &name])
                .output()
                .unwrap();
            assert_eq!(branch_name_ok(&name), out.status.success(), "{name:?}");
        }
        assert!(!branch_name_ok("") && !branch_name_ok("a\0b"));
        assert!(!branch_name_ok(&"a".repeat(MAX_NAME + 1)));
    }

    /// Scenario: A ref outside the agent's own folder, or a value with a second command in it, is handed to the one place that writes refs. It is refused there, whatever checked it before.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_only_refs_under_the_agents_own_folder_are_written() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let prefix = format!("{ROOT}p/");
        for (prefix, name) in [
            (prefix.as_str(), "refs/heads/main".to_string()),
            (&prefix, format!("{ROOT}q/main")),
            (&prefix, prefix.clone()),
            (&prefix, format!("{prefix}../q/main")),
            (
                &prefix,
                format!("{prefix}a\0{commit}\0\0update refs/heads/main"),
            ),
            ("refs/heads/", "refs/heads/main".into()),
            ("", "refs/heads/main".into()),
            (ROOT, format!("{ROOT}p/main")),
        ] {
            let mut refs = Refs::new(prefix);
            assert!(refs.update(&name, commit).is_err(), "{prefix:?} {name:?}");
            assert!(refs.commands.is_empty(), "{prefix:?} {name:?}");
        }
        let mut refs = Refs::new(&prefix);
        let value = format!("{commit}\0\0update refs/heads/main\0{commit}");
        assert!(refs.update(&format!("{prefix}main"), &value).is_err());
        assert!(refs.commands.is_empty());
        refs.update(&format!("{prefix}HEAD"), commit).unwrap();
        refs.update(&format!("{prefix}feature/x"), commit).unwrap();
        assert!(!refs.commands.is_empty());
    }

    /// Scenario: The deck prepares to ask an agent's host for its work: it reads where the work is kept and makes a file for the answer in the repository's git folder. With the agent's pane already closed, or its time already over, nothing of it runs: it says why, and leaves no file behind.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_preparing_a_return_ends_with_its_pane_and_its_time() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let repo = root.join("proj");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = crate::git_env::fixture_git(&repo, &root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "a"]);
        let open = super::super::work::Bound {
            stop: Arc::default(),
            until: Instant::now() + Duration::from_secs(60),
        };
        let (prefix, have, file) = prepare(&repo, "pane", None, &open).unwrap();
        assert_eq!(
            (prefix.as_str(), have.len()),
            ("refs/dot-agent-deck/substrate/pane/", 0)
        );
        drop(file);
        let scratch_files = || {
            std::fs::read_dir(repo.join(".git"))
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(SCRATCH))
                .count()
        };
        assert_eq!(scratch_files(), 0);

        let closed = super::super::work::Bound {
            stop: Arc::new(AtomicBool::new(true)),
            until: Instant::now() + Duration::from_secs(60),
        };
        let why = prepare(&repo, "pane", Some(prefix.clone()), &closed).unwrap_err();
        assert_eq!(why, super::super::work::STOPPED);
        let over = super::super::work::Bound {
            stop: Arc::default(),
            until: Instant::now(),
        };
        let why = prepare(&repo, "pane", Some(prefix), &over).unwrap_err();
        assert!(why.contains("took longer than it had"), "{why}");
        assert_eq!(scratch_files(), 0);
    }

    /// Scenario: The deck makes the file an agent's work arrives in, in the repository's git folder, after the agent's pane closed or once the return's time is over. It is not made: the deck says why, and no file is left (review R25-4, audit A25-4).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_the_file_for_a_return_is_not_made_once_its_pane_closed_or_its_time_is_over() {
        use super::super::work::{Bound, STOPPED, within};
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, _) = project(&root);
        let closed = Bound {
            stop: Arc::new(AtomicBool::new(true)),
            until: Instant::now() + Duration::from_secs(60),
        };
        let why = within(&closed, || scratch_file(&repo)).unwrap_err();
        assert_eq!(why, STOPPED);
        let over = Bound {
            stop: Arc::default(),
            until: Instant::now(),
        };
        let why = within(&over, || scratch_file(&repo)).unwrap_err();
        assert!(why.contains("took longer than it had"), "{why}");
        let left = std::fs::read_dir(repo.join(".git"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(SCRATCH))
            .count();
        assert_eq!(left, 0);
    }

    fn git(repo: &Path, root: &Path, args: &[&str]) -> String {
        let out = crate::git_env::fixture_git(repo, root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A repository at `root/proj` with one commit on `main`: where it is,
    /// and the commit.
    fn project(root: &Path) -> (std::path::PathBuf, String) {
        project_in(root, "sha1")
    }

    /// [`project`] in a repository of `format` objects (`sha1` or `sha256`).
    fn project_in(root: &Path, format: &str) -> (std::path::PathBuf, String) {
        let repo = root.join("proj");
        std::fs::create_dir(&repo).unwrap();
        git(
            &repo,
            root,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
        );
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        git(&repo, root, &["add", "-A"]);
        git(&repo, root, &["commit", "-q", "-m", "a"]);
        let commit = git(&repo, root, &["rev-parse", "HEAD"]);
        (repo, commit)
    }

    /// A bundle of `repo`'s `main` in `root`, named as the host names it:
    /// where it is, and its size.
    fn main_bundle(repo: &Path, root: &Path) -> (std::path::PathBuf, u64) {
        let name = format!("{}main", crate::agent_link::frame::BUNDLE_BRANCHES);
        git(repo, root, &["update-ref", &name, "HEAD"]);
        let file = root.join("main.bundle");
        git(
            repo,
            root,
            &["bundle", "create", "-q", file.to_str().unwrap(), &name],
        );
        git(repo, root, &["update-ref", "-d", &name]);
        let bytes = std::fs::metadata(&file).unwrap().len();
        (file, bytes)
    }

    /// What the host answers for `main` at `commit`, with a bundle of
    /// `bytes` or none.
    fn returned(commit: &str, bytes: Option<u64>) -> Returned {
        Returned {
            req: 1,
            branches: vec![crate::agent_link::frame::ReturnedBranch {
                name: "main".into(),
                commit: commit.into(),
            }],
            bundle: bytes,
            ..Default::default()
        }
    }

    const LIMITS: Limits = Limits {
        bytes: crate::substrate::work::DEFAULT_MAX_BUNDLE,
        objects: MAX_OBJECTS,
        memory: None,
    };

    /// Scenario: Other returns hold every slot for reading work into the deck's repositories. A save that brings no new commits, as one of an agent that changed nothing does, keeps its refs at once; one that brings a bundle waits for a slot, and gives up when its time is over or its pane closes, each saying why (review R25-3, R25-4, audit A25-4).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_return_with_nothing_to_read_in_does_not_wait_for_other_returns() {
        use super::super::work::{Bound, IMPORTS, IMPORTS_AT_ONCE, STOPPED, within};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, commit) = project(&root);
        let (file, bytes) = main_bundle(&repo, &root);
        let prefix = format!("{ROOT}pane/");
        let held: Vec<_> = (0..IMPORTS_AT_ONCE)
            .map(|_| IMPORTS.take().unwrap())
            .collect();
        let soon = |stop: &Arc<AtomicBool>, secs| Bound {
            stop: Arc::clone(stop),
            until: Instant::now() + Duration::from_secs(secs),
        };

        let asked = Instant::now();
        let refs = within(&soon(&Arc::default(), 5), || {
            keep_within(
                &repo,
                &prefix,
                &returned(&commit, None),
                None,
                std::slice::from_ref(&commit),
                LIMITS,
            )
        })
        .expect("kept without a slot");
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "{:?}",
            asked.elapsed()
        );
        assert_eq!(
            refs,
            [SavedRef {
                name: format!("{prefix}main"),
                commit: commit.clone(),
            }]
        );

        let asked = Instant::now();
        let late = within(&soon(&Arc::default(), 1), || {
            keep_within(
                &repo,
                &prefix,
                &returned(&commit, Some(bytes)),
                Some(&file),
                &[],
                LIMITS,
            )
        })
        .unwrap_err();
        assert!(late.contains("all the time this return had"), "{late}");
        assert!(
            asked.elapsed() >= Duration::from_millis(900),
            "{:?}",
            asked.elapsed()
        );

        let stop = Arc::new(AtomicBool::new(false));
        let stopped = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::SeqCst);
            });
            within(&soon(&stop, 60), || {
                keep_within(
                    &repo,
                    &prefix,
                    &returned(&commit, Some(bytes)),
                    Some(&file),
                    &[],
                    LIMITS,
                )
            })
            .unwrap_err()
        });
        assert_eq!(stopped, STOPPED);
        drop(held);
    }

    /// `data` as a zlib stream of stored blocks, which git inflates.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn zlib_stored(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01];
        let blocks: Vec<&[u8]> = data.chunks(0xffff).collect();
        for (i, block) in blocks.iter().enumerate() {
            out.push(u8::from(i + 1 == blocks.len()));
            let len = block.len() as u16;
            out.extend(len.to_le_bytes());
            out.extend((!len).to_le_bytes());
            out.extend(*block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for byte in data {
            a = (a + u32::from(*byte)) % 65521;
            b = (b + a) % 65521;
        }
        out.extend(((b << 16) | a).to_be_bytes());
        out
    }

    /// A pack object's header: its `kind` and `size`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn object_header(kind: u8, mut size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut byte = (kind << 4) | (size & 0x0f) as u8;
        size >>= 4;
        while size > 0 {
            out.push(byte | 0x80);
            byte = (size & 0x7f) as u8;
            size >>= 7;
        }
        out.push(byte);
        out
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn varint(mut n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let byte = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    /// A bundle in `dir` whose pack is a blob of `base` bytes and one delta
    /// of a few KiB that copies it again and again into a blob of `result`
    /// bytes: what git builds whole in memory to read it back. Where it is,
    /// and the blob's id, which its one ref names.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn expanding_bundle(dir: &Path, base: usize, result: usize) -> (std::path::PathBuf, String) {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let base: Vec<u8> = std::iter::repeat_with(|| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .take(base)
        .collect();
        let blob = dir.join("base");
        std::fs::write(&blob, &base).unwrap();
        let id = git(dir, dir, &["hash-object", blob.to_str().unwrap()]);
        let copies = result / base.len();
        let copy = [
            0x80 | 0x10 | 0x20 | 0x40,
            base.len() as u8,
            (base.len() >> 8) as u8,
            (base.len() >> 16) as u8,
        ];
        let mut delta = varint(base.len());
        delta.extend(varint(copies * base.len()));
        for _ in 0..copies {
            delta.extend(copy);
        }
        let mut pack = b"PACK".to_vec();
        pack.extend(2u32.to_be_bytes());
        pack.extend(2u32.to_be_bytes());
        pack.extend(object_header(3, base.len()));
        pack.extend(zlib_stored(&base));
        // OFS_DELTA: how far back its base begins.
        let mut back = pack.len() - 12;
        let mut offset = vec![(back & 0x7f) as u8];
        back >>= 7;
        while back > 0 {
            back -= 1;
            offset.insert(0, 0x80 | (back & 0x7f) as u8);
            back >>= 7;
        }
        pack.extend(object_header(6, delta.len()));
        pack.extend(offset);
        pack.extend(zlib_stored(&delta));
        // A pack ends with the SHA-1 of what is before it.
        let sum = <sha1::Sha1 as sha1::Digest>::digest(&pack);
        pack.extend_from_slice(&sum);
        let mut bundle = format!(
            "# v2 git bundle\n{id} {}main\n\n",
            crate::agent_link::frame::BUNDLE_BRANCHES
        )
        .into_bytes();
        bundle.extend(pack);
        let file = dir.join("expanding.bundle");
        std::fs::write(&file, bundle).unwrap();
        (file, id)
    }

    /// Scenario: An agent's work comes back as a small bundle with one delta that expands into a blob far larger than the memory the deck lets git use to read work back (`checkout.import_memory`). The save is refused, saying it needs more memory than that setting allows, and no ref of the agent's moves; an ordinary bundle under the same limit is kept (audit A25-2).
    #[cfg(target_os = "linux")]
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_return_that_needs_more_memory_than_the_deck_allows_is_refused() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, commit) = project(&root);
        let prefix = format!("{ROOT}pane/");
        let limits = Limits {
            memory: Some(48 << 20),
            ..LIMITS
        };
        let (file, blob) = expanding_bundle(&root, 64 << 10, 128 << 20);
        let bytes = std::fs::metadata(&file).unwrap().len();
        let why = keep_within(
            &repo,
            &prefix,
            &returned(&blob, Some(bytes)),
            Some(&file),
            &[],
            limits,
        )
        .unwrap_err();
        assert!(
            why.contains("memory") && why.contains("checkout.import_memory"),
            "{why}"
        );
        assert!(list(&repo, &prefix).unwrap().is_empty());

        let (file, bytes) = main_bundle(&repo, &root);
        let refs = keep_within(
            &repo,
            &prefix,
            &returned(&commit, Some(bytes)),
            Some(&file),
            &[],
            limits,
        )
        .expect("an ordinary bundle is kept under the limit");
        assert_eq!(refs.len(), 1);
    }

    /// What each look of the deck's watch found, with the leader it looked
    /// for.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    type Looks = std::sync::Arc<std::sync::Mutex<Vec<(u32, Vec<(u32, u64)>)>>>;

    /// A sampler that looks as the deck does ([`super::super::work::group_memory`])
    /// and keeps what each look found.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn recording() -> (super::super::work::Sampler, Looks) {
        let looks = Looks::default();
        let kept = std::sync::Arc::clone(&looks);
        let sampler = std::sync::Arc::new(move |leader| {
            let look = super::super::work::group_memory(leader);
            if let Ok(seen) = &look {
                kept.lock().unwrap().push((leader, seen.clone()));
            }
            look
        });
        (sampler, looks)
    }

    /// That nothing looks at git's memory once the command returned: the
    /// looks `looks` holds stay as they are for ten of the watch's ticks.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn watch_ended(looks: &Looks) {
        let then = looks.lock().unwrap().len();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(
            looks.lock().unwrap().len(),
            then,
            "the watch looked at git after its command ended"
        );
    }

    /// Scenario: An agent's work comes back as a small bundle with one delta that expands far past the memory the deck lets git use to read work back (`checkout.import_memory`), with only the deck's watch on git's memory: as on macOS, and on Linux with its per-process limit off. An ordinary bundle is kept under that limit first; then the expanding one is stopped by the watch, the save is refused naming the setting, and the agent's saved refs stay as they were. The watch looks no more once each command has ended (audit A26-2, A27-1).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_return_that_grows_past_the_memory_the_deck_allows_is_stopped_by_its_watch() {
        use crate::substrate::work::{looking_with, without_data_limit};
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, commit) = project(&root);
        let prefix = format!("{ROOT}pane/");
        let most = 48u64 << 20;
        let limits = Limits {
            memory: Some(most),
            ..LIMITS
        };
        let (sampler, looks) = recording();
        let keep = |returned: &Returned, file: &Path| {
            without_data_limit(|| {
                looking_with(sampler.clone(), || {
                    keep_within(&repo, &prefix, returned, Some(file), &[], limits)
                })
            })
        };

        let (file, bytes) = main_bundle(&repo, &root);
        let kept = keep(&returned(&commit, Some(bytes)), &file)
            .expect("an ordinary bundle is kept under the limit");
        assert_eq!(kept.len(), 1);
        watch_ended(&looks);

        let (file, blob) = expanding_bundle(&root, 64 << 10, 512 << 20);
        let bytes = std::fs::metadata(&file).unwrap().len();
        let why = keep(&returned(&blob, Some(bytes)), &file).unwrap_err();
        assert!(
            why.contains("memory") && why.contains("checkout.import_memory"),
            "{why}"
        );
        assert!(why.contains("git was stopped"), "not the watch: {why}");
        assert_eq!(list(&repo, &prefix).unwrap(), kept, "a saved ref moved");
        let looked = looks.lock().unwrap().clone();
        let (_, last) = looked.last().expect("the watch looked at git");
        assert!(last.iter().map(|(_, b)| b).sum::<u64>() > most, "{last:?}");
        watch_ended(&looks);
    }

    /// Scenario: An expanding bundle is fetched with only the deck's watch on git's memory, as the second half of every save does. `git fetch` hands the pack to an `index-pack` of its own, which builds the large blob; the watch counts that process too, so it stops the fetch, although `git fetch` itself held far less than the setting, and the refusal names `checkout.import_memory` (audit A27-1).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_the_watch_counts_the_git_process_that_reads_the_pack_not_only_the_one_it_started() {
        use crate::substrate::work::{looking_with, without_data_limit};
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, _) = project(&root);
        let most = 48u64 << 20;
        let (file, _) = expanding_bundle(&root, 64 << 10, 512 << 20);
        let names = HashSet::from([format!("{}main", crate::agent_link::frame::BUNDLE_BRANCHES)]);
        let (sampler, looks) = recording();
        let why = without_data_limit(|| {
            looking_with(sampler, || {
                fetch(&repo, file.to_str().unwrap(), &names, Some(most))
            })
        })
        .unwrap_err();
        assert!(
            why.contains("git was stopped") && why.contains("checkout.import_memory"),
            "{why}"
        );
        watch_ended(&looks);
        let looked = looks.lock().unwrap().clone();
        let (leader, last) = looked.last().expect("the watch looked at git");
        let of_leader: u64 = last
            .iter()
            .filter(|(p, _)| p == leader)
            .map(|(_, b)| b)
            .sum();
        let of_others: u64 = last
            .iter()
            .filter(|(p, _)| p != leader)
            .map(|(_, b)| b)
            .sum();
        // The look that stopped git: the sum is past the setting, which the
        // fetch alone is not, so the processes it started had to be counted.
        assert!(
            of_leader < most && of_leader + of_others > most,
            "git fetch held {of_leader} bytes, the processes it started {of_others}: {last:?}"
        );
    }

    /// Scenario: The deck's watch could not read how much memory git held while it read an agent's work back, so it stopped git. The save is refused saying the deck could not measure git's memory, with the reason, and does not tell the user to raise `checkout.import_memory`, which would not help (audit A27-2).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_an_import_the_deck_cannot_measure_is_refused_without_blaming_the_setting() {
        use crate::substrate::work::Memory;
        let held = Memory {
            unmeasured: Some("the memory of git process 42 could not be read: denied".into()),
            ..Memory::default()
        };
        let why = import_failed("", held, Some(2 << 30));
        assert!(why.contains("could not read how much memory"), "{why}");
        assert!(
            why.contains("process 42 could not be read: denied"),
            "{why}"
        );
        assert!(why.contains("not saved"), "{why}");
        assert!(!why.contains("raise"), "{why}");
    }

    /// Scenario: git fails while reading an agent's work back. The deck names `checkout.import_memory` only when that setting could have caused it: git ran out of memory (in any case of the words, zlib's included) while the setting held each git process, or the deck's watch stopped git past it. A git that ran out of memory under no limit of the deck's, or under a lower one the daemon was started with, and an ordinary git failure, are reported with git's own words (audit A26-4, review R26-1).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_running_out_of_memory_is_put_on_the_setting_only_where_it_held_git() {
        use crate::substrate::work::Memory;
        let most = Some(2u64 << 30);
        let held = Memory {
            per_process: true,
            ..Memory::default()
        };
        let names = |why: &str| why.contains("checkout.import_memory");
        let malloc = "fatal: Out of memory, malloc failed (tried to allocate 536870913 bytes)";
        let zlib = "error: inflate: out of memory (stream error)\nfatal: pack has bad object";
        assert!(names(&import_failed(malloc, held.clone(), most)), "malloc");
        assert!(names(&import_failed(zlib, held.clone(), most)), "zlib");
        let unheld = import_failed(malloc, Memory::default(), most);
        assert!(!names(&unheld) && unheld.contains(malloc), "{unheld}");
        let off = import_failed(malloc, Memory::default(), None);
        assert!(!names(&off) && off.contains(malloc), "{off}");
        let bad = import_failed("fatal: pack has bad object", held, most);
        assert!(!names(&bad) && bad.contains("pack has bad object"), "{bad}");
        let watched = Memory {
            stopped_at: Some(3 << 30),
            ..Memory::default()
        };
        let stopped = import_failed("", watched, most);
        assert!(names(&stopped) && stopped.contains("3072 MiB"), "{stopped}");
    }

    /// A commit on top of `base` in `repo`, as the host makes one of the
    /// changes not committed yet.
    fn uncommitted_on(repo: &Path, root: &Path, base: &str) -> String {
        let tree = git(repo, root, &["rev-parse", &format!("{base}^{{tree}}")]);
        git(
            repo,
            root,
            &["commit-tree", &tree, "-p", base, "-m", "uncommitted"],
        )
    }

    /// Scenario: An agent's first save brings branch `z` and changes it had not committed. The ref that claims its place in the deck's repository points at the commit the agent was sent (here also the branch's), not at the uncommitted changes, so once a later save finds them committed or dropped nothing of them stays behind under a ref `pane work` does not show (audit AQ-3).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_the_claim_points_at_a_commit_not_at_uncommitted_changes() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path();
        let (repo, commit) = project(root);
        let wip = uncommitted_on(&repo, root, &commit);
        let prefix = prefix_for(&repo, "pane").unwrap();
        let first = Returned {
            req: 1,
            branches: vec![crate::agent_link::frame::ReturnedBranch {
                name: "z".into(),
                commit: commit.clone(),
            }],
            uncommitted: Some(wip.clone()),
            ..Default::default()
        };
        let have = vec![commit.clone(), wip.clone()];
        let saved = keep_at(
            &repo,
            Place::First {
                prefix: &prefix,
                pane: "pane",
                seed: &commit,
            },
            &first,
            None,
            &have,
            LIMITS,
        )
        .unwrap();
        assert_eq!(saved.prefix.as_deref(), Some(prefix.as_str()));
        let claim = format!("{prefix}{CLAIM}");
        let claimed = || git(&repo, root, &["rev-parse", &claim]);
        assert_eq!(
            claimed(),
            commit,
            "the claim is the commit the agent was sent"
        );
        // The next save finds the changes gone; the claim still names no
        // uncommitted changes, and is still there.
        let later = Returned {
            uncommitted: None,
            ..first
        };
        keep(&repo, &prefix, &later, None, &have).unwrap();
        assert!(
            list(&repo, &prefix)
                .unwrap()
                .iter()
                .all(|r| r.commit != wip)
        );
        assert_eq!(claimed(), commit);
    }

    /// A commit of `base`'s files in `repo` on no commit, as the host makes
    /// one of the changes not committed yet where nothing is checked out.
    fn uncommitted_on_nothing(repo: &Path, root: &Path, base: &str) -> String {
        let tree = git(repo, root, &["rev-parse", &format!("{base}^{{tree}}")]);
        git(repo, root, &["commit-tree", &tree, "-m", "uncommitted"])
    }

    /// Scenario: An agent's first save brings only changes it had not committed, once on top of a commit and once on no commit at all (an orphan history with nothing committed yet). Both saves are kept, and the ref that claims their place points at the commit the agent was sent, so once a later save finds the changes committed or gone nothing of them stays behind under a ref `pane work` does not show (audit AQ2-1, review RQ2-4).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_first_save_of_only_uncommitted_changes_is_kept_with_or_without_a_commit_under_them()
     {
        for on_a_commit in [true, false] {
            let scratch = crate::test_temp::tempdir().unwrap();
            let root = scratch.path();
            let (repo, seed) = project(root);
            let wip = if on_a_commit {
                uncommitted_on(&repo, root, &seed)
            } else {
                uncommitted_on_nothing(&repo, root, &seed)
            };
            let prefix = prefix_for(&repo, "pane").unwrap();
            let first = Returned {
                req: 1,
                uncommitted: Some(wip.clone()),
                ..Default::default()
            };
            let have = vec![seed.clone(), wip.clone()];
            let saved = keep_at(
                &repo,
                Place::First {
                    prefix: &prefix,
                    pane: "pane",
                    seed: &seed,
                },
                &first,
                None,
                &have,
                LIMITS,
            )
            .unwrap_or_else(|why| panic!("on a commit: {on_a_commit}: {why}"));
            assert_eq!(saved.prefix.as_deref(), Some(prefix.as_str()));
            assert_eq!(
                saved.refs,
                vec![SavedRef {
                    name: format!("{prefix}{WIP}"),
                    commit: wip.clone(),
                }],
                "on a commit: {on_a_commit}"
            );
            let claim = format!("{prefix}{CLAIM}");
            let claimed = || git(&repo, root, &["rev-parse", &claim]);
            assert_eq!(
                claimed(),
                seed,
                "the claim is the commit the agent was sent"
            );
            let later = Returned {
                uncommitted: None,
                ..first
            };
            keep(&repo, &prefix, &later, None, &have).unwrap();
            assert!(
                list(&repo, &prefix)
                    .unwrap()
                    .iter()
                    .all(|r| r.commit != wip),
                "on a commit: {on_a_commit}: nothing holds the dropped changes"
            );
            assert_eq!(claimed(), seed);
        }
    }

    /// Scenario: The deck's repository no longer has the commit an agent was sent when its first save arrives. The save is kept whatever it brings (a branch, uncommitted changes on a commit, or uncommitted changes on no commit at all), and the ref that claims its place points at an empty commit of the deck's own, with no parent and no files, rather than at anything of the person's or the agent's, so the claim keeps no history a later save drops (audit AQ2-1, AQ3-2). The same holds in a repository of SHA-256 objects.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_without_the_commit_the_agent_was_sent_the_claim_is_an_empty_commit_of_its_own() {
        for format in ["sha1", "sha256"] {
            let scratch = crate::test_temp::tempdir().unwrap();
            let root = scratch.path();
            let (repo, commit) = project_in(root, format);
            let gone = if format == "sha1" {
                "0123456789abcdef0123456789abcdef01234567".to_string()
            } else {
                "0123456789abcdef".repeat(4)
            };
            let wip = uncommitted_on(&repo, root, &commit);
            let orphan = uncommitted_on_nothing(&repo, root, &commit);
            let first = |branches: Vec<crate::agent_link::frame::ReturnedBranch>,
                         uncommitted: &str| Returned {
                req: 1,
                branches,
                uncommitted: Some(uncommitted.to_string()),
                ..Default::default()
            };
            let have = vec![commit.clone(), wip.clone(), orphan.clone()];
            let save = |returned: &Returned| {
                let prefix = prefix_for(&repo, "pane").unwrap();
                keep_at(
                    &repo,
                    Place::First {
                        prefix: &prefix,
                        pane: "pane",
                        seed: &gone,
                    },
                    returned,
                    None,
                    &have,
                    LIMITS,
                )
                .map(|saved| {
                    let prefix = saved.prefix.unwrap();
                    (
                        git(&repo, root, &["rev-parse", &format!("{prefix}{CLAIM}")]),
                        saved.refs,
                    )
                })
            };
            let branch = vec![crate::agent_link::frame::ReturnedBranch {
                name: "z".into(),
                commit: commit.clone(),
            }];
            let empty_tree = crate::git_env::fixture_git(&repo, root)
                .args(["hash-object", "-t", "tree", "--stdin"])
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let empty_tree = String::from_utf8(empty_tree.stdout)
                .unwrap()
                .trim()
                .to_string();
            for (returned, what) in [
                (first(branch, &orphan), "a branch"),
                (first(Vec::new(), &wip), "uncommitted changes on a commit"),
                (
                    first(Vec::new(), &orphan),
                    "uncommitted changes on no commit",
                ),
            ] {
                let (claimed, refs) =
                    save(&returned).unwrap_or_else(|why| panic!("{format}: {what}: {why}"));
                assert!(
                    refs.iter().any(|r| r.name.ends_with(WIP)),
                    "{format}: {what}: the work is kept: {refs:?}"
                );
                assert_ne!(claimed, commit, "{format}: {what}");
                assert_eq!(
                    git(&repo, root, &["rev-parse", &format!("{claimed}^{{tree}}")]),
                    empty_tree,
                    "{format}: {what}: the claim has no files"
                );
                assert_eq!(
                    git(&repo, root, &["rev-list", "--count", &claimed]),
                    "1",
                    "{format}: {what}: the claim has no history"
                );
                assert_eq!(
                    git(&repo, root, &["cat-file", "-t", &claimed]),
                    "commit",
                    "{format}: {what}"
                );
            }
            let fsck = crate::git_env::fixture_git(&repo, root)
                .args(["fsck", "--no-progress", "--strict"])
                .output()
                .unwrap();
            assert!(
                fsck.status.success(),
                "{format}: {}",
                String::from_utf8_lossy(&fsck.stderr)
            );
        }
    }

    /// Scenario: Another save holds the lock on the ref an agent's first save claims its place with, which git reports as a failure to lock the ref while nothing is there yet. The save waits and tries again rather than failing, and keeps its work at that place once the lock is gone (Qodo, PR #2732; RQ-2).
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_first_save_waits_out_a_lock_on_its_claim() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path();
        let (repo, commit) = project(root);
        let prefix = prefix_for(&repo, "pane").unwrap();
        let dir = repo.join(".git").join(&prefix);
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join(format!("{CLAIM}.lock"));
        std::fs::write(&lock, "").unwrap();
        let held = lock.clone();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            std::fs::remove_file(held).unwrap();
        });
        let saved = keep_at(
            &repo,
            Place::First {
                prefix: &prefix,
                pane: "pane",
                seed: &commit,
            },
            &returned(&commit, None),
            None,
            std::slice::from_ref(&commit),
            LIMITS,
        );
        release.join().unwrap();
        let saved = saved.expect("the save waits for the lock");
        assert_eq!(saved.prefix.as_deref(), Some(prefix.as_str()));
        assert_eq!(
            git(&repo, root, &["rev-parse", &format!("{prefix}main")]),
            commit
        );
    }
}

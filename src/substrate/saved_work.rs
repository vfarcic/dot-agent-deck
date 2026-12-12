//! PRD #2662 M5b: where the work of an agent in Substrate is kept on the
//! deck's machine: refs of the project's own repository, under
//! `refs/dot-agent-deck/substrate/<pane>/`.
//!
//! What comes back was written by the agent, so it is checked before any ref
//! names it: git checks each object, only the refs the answer announces are
//! read from its bundle, and a commit the answer says the deck has already
//! must be one it does. The refs move together or not at all. Nothing here
//! touches the person's branches, work tree or index.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use super::work::{Ran, read, run_git};
use crate::agent_link::frame::{BUNDLE_BRANCHES, BUNDLE_DETACHED, BUNDLE_UNCOMMITTED, Returned};

/// The refs the deck keeps agents' work under.
pub const ROOT: &str = "refs/dot-agent-deck/substrate/";

/// The ref, under an agent's own, of its uncommitted changes.
pub const WIP: &str = "wip";

/// The most branches one answer may name.
const MAX_BRANCHES: usize = 1000;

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
/// left.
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

/// Where a branch is kept, under an agent's prefix: its own name, or beside
/// the deck's own two there.
fn branch_ref(branch: &str) -> String {
    match branch.split('/').next() {
        Some(WIP | "HEAD" | "heads") => format!("heads/{branch}"),
        _ => branch.to_string(),
    }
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
    let refs = returned.refs();
    if refs.len() > MAX_BRANCHES {
        return Err(format!(
            "the agent's project has over {MAX_BRANCHES} branches"
        ));
    }
    for (_, commit) in &refs {
        let hex = commit.bytes().all(|b| b.is_ascii_hexdigit());
        if !hex || !matches!(commit.len(), 40 | 64) {
            return Err("the agent's host named something that is not a commit".into());
        }
    }
    let bundled = match bundle {
        Some(bundle) => take(repo, &refs, bundle)?,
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
    let wanted: HashMap<String, &str> = refs
        .iter()
        .map(|(name, commit)| {
            let under = match name.as_str() {
                BUNDLE_UNCOMMITTED => WIP.to_string(),
                BUNDLE_DETACHED => "HEAD".to_string(),
                name => branch_ref(name.strip_prefix(BUNDLE_BRANCHES).unwrap_or(name)),
            };
            (format!("{prefix}{under}"), *commit)
        })
        .collect();
    set(repo, prefix, &wanted, returned.uncommitted_too_large)?;
    list(repo, prefix)
}

/// Read `bundle` into the repository, without naming anything in it: the
/// names of `refs` it held.
fn take(repo: &Path, refs: &[(String, &str)], bundle: &Path) -> Result<HashSet<String>, String> {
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
    let mut args = vec![
        "-c",
        "fetch.fsckObjects=true",
        // Old commits of real projects have these, and they harm nothing.
        "-c",
        "fetch.fsck.zeroPaddedFilemode=ignore",
        "-c",
        "fetch.fsck.badTimezone=ignore",
        "-c",
        "fetch.fsck.missingSpaceBeforeDate=ignore",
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
        &path,
    ];
    args.extend(held.iter().map(String::as_str));
    done(repo, &args, None, FETCH_LIMIT)?;
    Ok(held)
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

/// Make the refs under `prefix` say `wanted`, in one step. The uncommitted
/// changes' ref goes when there are none any more, unless they were
/// `left_out`.
fn set(
    repo: &Path,
    prefix: &str,
    wanted: &HashMap<String, &str>,
    left_out: bool,
) -> Result<(), String> {
    let now = list(repo, prefix)?;
    let wip = format!("{prefix}{WIP}");
    // A branch `a` the agent deleted is in the way of its new `a/b`, and the
    // other way round; git keeps no two such refs.
    let in_the_way = |old: &str| {
        wanted.keys().any(|new| {
            new.strip_prefix(old).is_some_and(|r| r.starts_with('/'))
                || old
                    .strip_prefix(new.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    };
    let mut gone = Vec::new();
    let mut moved = Vec::new();
    for old in &now {
        let past = old.name == wip && !left_out && !wanted.contains_key(&wip);
        if past || in_the_way(&old.name) {
            gone.extend(format!("delete {}\0{}\0", old.name, old.commit).into_bytes());
        }
    }
    for (name, commit) in wanted {
        if !now
            .iter()
            .any(|old| old.name == *name && old.commit == *commit)
        {
            moved.extend(format!("update {name}\0{commit}\0\0").into_bytes());
        }
    }
    for changes in [gone, moved] {
        if !changes.is_empty() {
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
            done(repo, &args, Some(&changes), REFS_LIMIT)?;
        }
    }
    Ok(())
}

/// Run git in `repo` for what it does, with `input` on its stdin.
fn done(repo: &Path, args: &[&str], input: Option<&[u8]>, limit: Duration) -> Result<(), String> {
    let stdin = match input {
        None => std::process::Stdio::null(),
        Some(bytes) => {
            use std::io::{Seek as _, Write as _};
            let mut file = tempfile::tempfile().map_err(|e| e.to_string())?;
            file.write_all(bytes)
                .and_then(|()| file.rewind())
                .map_err(|e| e.to_string())?;
            file.into()
        }
    };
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

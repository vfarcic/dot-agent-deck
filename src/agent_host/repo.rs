//! PRD #2662 M5b: the agent host's git, on the agent's own files.
//!
//! The project an agent works on belongs to the agent: its files, its
//! `.git/config`, its hooks and its filters. So the host never runs git there
//! with its own rights. It runs `dot-agent-deck agent-host-git`
//! ([`super::checkout`] starts it, dropped to the agent's user when the host
//! is root, with the agent's environment and nothing else), and this module
//! is what that child does. Its request is JSON in its argument; a bundle
//! arrives on its stdin; what it says goes to stdout, one line each, and why
//! it failed to stderr.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::agent_link::frame::{Checkout, Returned, ReturnedBranch, WorkAsk};

/// What the host asks of the child.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Make `checkout` in `work`.
    Checkout { work: PathBuf, checkout: Checkout },
    /// Write the work in `work/<name>` to stdout ([`give_back`]).
    Return {
        work: PathBuf,
        name: String,
        ask: WorkAsk,
    },
}

/// The identity of a commit the agent makes when nothing else names one: the
/// deck sends no name or address of the person's, and without any git
/// refuses to commit. A role's `GIT_AUTHOR_*` and `GIT_COMMITTER_*`
/// (`env_passthrough`) win over it.
const DEFAULT_IDENTITY: [(&str, &str); 2] = [
    ("user.name", "DOT Deck agent"),
    ("user.email", "agent@dot-agent-deck.invalid"),
];

/// `dot-agent-deck agent-host-git <request>`.
pub fn run(request: &str) -> Result<(), String> {
    let request: Request =
        serde_json::from_str(request).map_err(|e| format!("not a git request: {e}"))?;
    let mut stdout = std::io::stdout();
    match request {
        Request::Checkout { work, checkout } => check_out(
            &work,
            &checkout,
            &mut std::io::stdin().lock(),
            &mut |line| {
                let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
            },
        ),
        Request::Return { work, name, ask } => give_back(&work, &name, &ask, &mut stdout),
    }
}

/// Make `checkout` at `work/<name>`: the remote fetched when it has one, the
/// commits in `bundle` added, and its commit checked out on its branch. It
/// is made beside that name and renamed over it, so a folder at the name is
/// a whole checkout; one that is there already is the agent's, and is left
/// as it is.
pub fn check_out(
    work: &Path,
    checkout: &Checkout,
    bundle: &mut dyn Read,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let at = work.join(&checkout.name);
    if std::fs::symlink_metadata(&at).is_ok() {
        return Ok(());
    }
    // Whatever a checkout that was stopped left behind.
    for entry in std::fs::read_dir(work).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(HALF_MADE) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let beside = tempfile::Builder::new()
        .prefix(HALF_MADE)
        .tempdir_in(work)
        .map_err(|e| format!("{}: {e}", work.display()))?;
    let made = beside.path().join("repo");
    fill(&made, beside.path(), checkout, bundle, say)?;
    std::fs::rename(&made, &at).or_else(|e| {
        // Another checkout of the same project got there first.
        if std::fs::symlink_metadata(&at).is_ok() {
            Ok(())
        } else {
            Err(format!("{}: {e}", at.display()))
        }
    })
}

/// The name a checkout being made starts with.
const HALF_MADE: &str = ".dad-checkout-";

/// Make `checkout` at `made`, keeping its bundle in `beside`.
fn fill(
    made: &Path,
    beside: &Path,
    checkout: &Checkout,
    bundle: &mut dyn Read,
    say: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let path = |p: &Path| p.to_string_lossy().into_owned();
    // The project's own object format, which its commit's name tells: git's
    // default on this host may be another one, which reads none of its
    // objects (Qodo, PR #2732).
    let format = object_format(&checkout.commit)?;
    git(
        beside,
        &[
            "init",
            "--quiet",
            &format!("--object-format={format}"),
            &path(made),
        ],
    )?;
    if let Some(url) = &checkout.url {
        say(&format!("cloning {url}"));
        // Fetched rather than cloned: a clone makes a local branch of the
        // remote's default one, which the person may not have.
        git(made, &["remote", "add", "origin", url])?;
        git(made, &["fetch", "--quiet", "origin"])?;
        // What tools read as the project's default branch. It asks the
        // remote once more; without an answer there is none.
        let _ = git(made, &["remote", "set-head", "origin", "--auto"]);
    }
    if checkout.bundle.is_some() {
        let file = beside.join("bundle");
        std::fs::File::create(&file)
            .and_then(|mut to| std::io::copy(bundle, &mut to))
            .map_err(|e| format!("{}: {e}", file.display()))?;
        git(
            made,
            &["fetch", "--quiet", "--no-tags", &path(&file), "HEAD"],
        )
        .map_err(|why| {
            if why.contains("prerequisite") {
                format!(
                    "the project's unpushed commits are based on commits its remote no longer \
                     has: run git fetch --prune in the project, then start the agent again ({why})"
                )
            } else {
                why
            }
        })?;
        let _ = std::fs::remove_file(&file);
    }
    let commit = checkout.commit.as_str();
    let held = format!("{commit}^{{commit}}");
    let short: String = commit.chars().take(12).collect();
    if git(made, &["cat-file", "-e", &held]).is_err() {
        // On the remote, but on no branch of it any more.
        let fetched = checkout.url.is_some()
            && git(made, &["fetch", "--quiet", "origin", commit]).is_ok()
            && git(made, &["cat-file", "-e", &held]).is_ok();
        if !fetched {
            return Err(format!(
                "the project's remote does not have commit {short}, although it did when this \
                 project was last fetched: run git fetch --prune in the project, then start the \
                 agent again"
            ));
        }
    }
    for (key, value) in DEFAULT_IDENTITY {
        git(made, &["config", "--local", key, value])?;
    }
    match &checkout.branch {
        Some(branch) => {
            git(
                made,
                &["checkout", "--quiet", "--force", "-B", branch, commit, "--"],
            )?;
            let remote = format!("refs/remotes/origin/{branch}");
            if git(made, &["rev-parse", "--verify", "--quiet", &remote]).is_ok() {
                let upstream = format!("--set-upstream-to=origin/{branch}");
                git(made, &["branch", "--quiet", &upstream, branch])?;
            }
            say(&format!("checked out {branch} at {short}"));
        }
        None => {
            git(
                made,
                &["checkout", "--quiet", "--force", "--detach", commit, "--"],
            )?;
            say(&format!("checked out {short}"));
        }
    }
    Ok(())
}

/// The object format of the repository `commit` is a commit of, told by the
/// length of its name: 40 hex digits for SHA-1, 64 for SHA-256.
fn object_format(commit: &str) -> Result<&'static str, String> {
    let hex = commit.bytes().all(|b| b.is_ascii_hexdigit());
    match commit.len() {
        40 if hex => Ok("sha1"),
        64 if hex => Ok("sha256"),
        _ => Err(format!(
            "the deck named commit {:?}, which is neither a SHA-1 nor a SHA-256 commit",
            commit.chars().take(70).collect::<String>()
        )),
    }
}

/// Run git in `dir`: what it printed, or why it failed. It asks nobody for
/// a password, and starts no upkeep that would outlive it.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    run_git(&mut git_command(dir, args), args[0])
}

/// The command [`git`] runs.
fn git_command(dir: &Path, args: &[&str]) -> std::process::Command {
    let mut command = crate::git_env::git_at(dir);
    command
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null());
    command
}

/// Run `command`, git's `name`: what it printed, or why it failed.
fn run_git(command: &mut std::process::Command, name: &str) -> Result<String, String> {
    let out = command
        .output()
        .map_err(|e| format!("cannot run git on the agent's host: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let why = String::from_utf8_lossy(&out.stderr);
    // One line: it ends in a pane's last line.
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    let hint = if why.contains("could not read Username") || why.contains("Authentication failed") {
        " (the deck sends a git token only where git_token_secret and git_hosts in the Substrate \
         settings say)"
    } else {
        ""
    };
    Err(format!("git {name}: {why}{hint}"))
}

/// The name a return's scratch folder starts with.
const GIVING_BACK: &str = ".dad-return-";

/// Write the agent's work in `work/<name>` to `out`, as `ask` wants it: one
/// line of JSON ([`Returned`]), then the bundle it announces.
///
/// The project is only read. What is not committed becomes a commit through
/// an index and an object folder of this function's own, so neither the
/// agent's index nor its repository changes, untracked files are included,
/// and the same work always makes the same commit. (`git stash create`
/// would leave the untracked files out.)
pub fn give_back(
    work: &Path,
    name: &str,
    ask: &WorkAsk,
    out: &mut dyn Write,
) -> Result<(), String> {
    let top = work.join(name);
    // Whatever a return that was stopped left behind.
    for entry in std::fs::read_dir(work).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(GIVING_BACK) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let beside = tempfile::Builder::new()
        .prefix(GIVING_BACK)
        .tempdir_in(work)
        .map_err(|e| format!("{}: {e}", work.display()))?;
    let (returned, bundle) = gather(&top, beside.path(), ask)?;
    let failed = |e: std::io::Error| format!("the work could not be sent: {e}");
    let line = serde_json::to_string(&returned).map_err(|e| e.to_string())?;
    writeln!(out, "{line}").map_err(failed)?;
    if let Some(file) = bundle {
        let mut file = std::fs::File::open(file).map_err(failed)?;
        std::io::copy(&mut file, out).map_err(failed)?;
    }
    out.flush().map_err(failed)
}

/// What is in the project at `top` now, and the file in `beside` that holds
/// its bundle.
fn gather(top: &Path, beside: &Path, ask: &WorkAsk) -> Result<(Returned, Option<PathBuf>), String> {
    // A folder inside another repository would answer for that one.
    if !top.join(".git").exists() {
        return Err("the agent's folder is no longer a git repository".into());
    }
    let branches = git(
        top,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/heads",
        ],
    )?;
    let head = git(top, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).ok();
    let on_branch = git(top, &["symbolic-ref", "--quiet", "HEAD"]).is_ok();
    let mut returned = Returned {
        req: ask.req,
        branches: branches
            .lines()
            .filter_map(|line| {
                let (commit, name) = line.split_once(' ')?;
                Some(ReturnedBranch {
                    name: name.strip_prefix("refs/heads/")?.to_string(),
                    commit: commit.to_string(),
                })
            })
            .collect(),
        detached: head.clone().filter(|_| !on_branch),
        ..Returned::default()
    };

    // A repository of this function's own that reads the agent's objects.
    let scratch = beside.join("gathered");
    let format = git(top, &["rev-parse", "--show-object-format"])?;
    let scratch_arg = scratch.to_string_lossy().into_owned();
    git(
        beside,
        &[
            "init",
            "--quiet",
            "--bare",
            &format!("--object-format={format}"),
            &scratch_arg,
        ],
    )?;
    let objects = top.join(git(top, &["rev-parse", "--git-path", "objects"])?);
    std::fs::write(
        scratch.join("objects/info/alternates"),
        format!("{}\n", objects.display()),
    )
    .map_err(|e| format!("{}: {e}", scratch.display()))?;
    returned.uncommitted = uncommitted(top, &scratch, &objects, head.as_deref())?;

    let bundle = match bundle(&scratch, beside, &returned, ask)? {
        Bundled::Is(bundle) => bundle,
        Bundled::TooLarge => {
            // The commits alone, when there is something to leave out.
            let without = Returned {
                uncommitted: None,
                uncommitted_too_large: true,
                ..returned.clone()
            };
            let alone = match returned.uncommitted {
                Some(_) => bundle(&scratch, beside, &without, ask)?,
                None => Bundled::TooLarge,
            };
            let Bundled::Is(bundle) = alone else {
                return Err(format!(
                    "the agent's commits are over the limit of {}: push them, or raise \
                     checkout.max_bundle in the Substrate settings",
                    crate::substrate::work::mib(ask.max)
                ));
            };
            returned = without;
            bundle
        }
    };
    returned.bundle = bundle.as_ref().map(|(_, bytes)| *bytes);
    Ok((returned, bundle.map(|(file, _)| file)))
}

/// The commit, in `scratch`, of everything in the work tree at `top` that
/// `head` does not have; `None` when there is nothing.
fn uncommitted(
    top: &Path,
    scratch: &Path,
    objects: &Path,
    head: Option<&str>,
) -> Result<Option<String>, String> {
    let index = scratch.join("index");
    // The agent's own index first, which holds what git read of each file
    // before, so it is not all read again.
    let own = top.join(git(top, &["rev-parse", "--git-path", "index"])?);
    let _ = std::fs::copy(own, &index);
    let when = match head {
        Some(head) => git(top, &["show", "--no-patch", "--format=%ct", head])?,
        None => "0".into(),
    };
    let when = format!("@{when} +0000");
    let (who, address) = (DEFAULT_IDENTITY[0].1, DEFAULT_IDENTITY[1].1);
    let own = |args: &[&str]| {
        run_git(
            git_command(top, args)
                .env("GIT_INDEX_FILE", &index)
                .env("GIT_OBJECT_DIRECTORY", scratch.join("objects"))
                .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects)
                // The same work makes the same commit.
                .env("GIT_AUTHOR_NAME", who)
                .env("GIT_AUTHOR_EMAIL", address)
                .env("GIT_AUTHOR_DATE", &when)
                .env("GIT_COMMITTER_NAME", who)
                .env("GIT_COMMITTER_EMAIL", address)
                .env("GIT_COMMITTER_DATE", &when),
            args[0],
        )
    };
    own(&["add", "--all", "--", "."])?;
    let tree = own(&["write-tree"])?;
    let mut commit = vec![
        "commit-tree",
        "-m",
        "Uncommitted changes of a DOT Deck agent",
    ];
    if let Some(head) = head {
        if own(&["rev-parse", &format!("{head}^{{tree}}")])? == tree {
            return Ok(None);
        }
        commit.extend(["-p", head]);
    } else if own(&["ls-files"])?.is_empty() {
        return Ok(None);
    }
    commit.push(&tree);
    own(&commit).map(Some)
}

/// [`bundle`]'s answer.
enum Bundled {
    /// The file and its bytes; `None` when the deck has every commit.
    Is(Option<(PathBuf, u64)>),
    TooLarge,
}

/// The bundle of what `returned` names and the deck does not have, made by
/// `scratch` in `beside`.
fn bundle(
    scratch: &Path,
    beside: &Path,
    returned: &Returned,
    ask: &WorkAsk,
) -> Result<Bundled, String> {
    // Only what is here can be left out: the deck's copy of the agent's
    // uncommitted changes is not.
    let basis: Vec<&str> = ask
        .have
        .iter()
        .map(String::as_str)
        .filter(|c| {
            !c.starts_with('-')
                && git(scratch, &["cat-file", "-e", &format!("{c}^{{commit}}")]).is_ok()
        })
        .collect();
    let mut names = Vec::new();
    for (name, commit) in returned.refs() {
        let mut args = vec!["rev-list", "--max-count=1", commit, "--not"];
        args.extend(&basis);
        if ask.have.iter().any(|c| c == commit) || git(scratch, &args)?.is_empty() {
            continue;
        }
        git(scratch, &["update-ref", &name, commit])?;
        names.push(name);
    }
    if names.is_empty() {
        return Ok(Bundled::Is(None));
    }
    let mut args = vec!["bundle", "create", "--quiet", "-"];
    args.extend(names.iter().map(String::as_str));
    args.push("--not");
    args.extend(&basis);
    let path = beside.join("bundle");
    let mut child = git_command(scratch, &args)
        .stdout(std::process::Stdio::piped())
        // Its words reach the host with this process's own.
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot run git on the agent's host: {e}"))?;
    let mut from = child.stdout.take().expect("stdout is piped");
    let copied = std::fs::File::create(&path)
        .and_then(|mut to| std::io::copy(&mut (&mut from).take(ask.max + 1), &mut to));
    drop(from);
    if !matches!(&copied, Ok(bytes) if *bytes <= ask.max) {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| format!("git bundle: {e}"))?;
    match copied {
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(bytes) if bytes > ask.max => Ok(Bundled::TooLarge),
        Ok(_) if !status.success() => Err(format!("git bundle ended with {status}")),
        Ok(bytes) => Ok(Bundled::Is(Some((path, bytes)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_env::fixture_git;
    use crate::substrate::saved_work;
    use crate::substrate::work::{CheckoutPlan, DEFAULT_MAX_BUNDLE, Seed, plan};
    use spec::spec;

    fn git(dir: &Path, root: &Path, args: &[&str]) -> String {
        let out = fixture_git(dir, root).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(dir: &Path, root: &Path, file: &str) -> String {
        std::fs::write(dir.join(file), file).unwrap();
        git(dir, root, &["add", "-A"]);
        git(dir, root, &["commit", "-q", "-m", file]);
        git(dir, root, &["rev-parse", "HEAD"])
    }

    fn planned(dir: &Path) -> CheckoutPlan {
        match plan(dir, DEFAULT_MAX_BUNDLE, &[]).unwrap() {
            Seed::Checkout(plan) => *plan,
            Seed::Empty(why) => panic!("{why:?}"),
        }
    }

    /// [`check_out`] of `plan` in `work`, and what it said.
    fn made(work: &Path, plan: &mut CheckoutPlan) -> Result<Vec<String>, String> {
        let mut said = Vec::new();
        let mut empty = std::io::empty();
        let bundle: &mut dyn Read = match plan.bundle.as_mut() {
            Some(file) => file,
            None => &mut empty,
        };
        check_out(work, &plan.spec, bundle, &mut |l| said.push(l.to_string()))?;
        Ok(said)
    }

    /// A remote at `<root>/remote.git` holding `main`, and a clone of it.
    fn remote_and_clone(root: &Path) -> (PathBuf, PathBuf, String) {
        let first = root.join("first");
        std::fs::create_dir(&first).unwrap();
        git(&first, root, &["init", "-q", "-b", "main"]);
        let pushed = commit(&first, root, "pushed.txt");
        let (remote, clone) = (root.join("remote.git"), root.join("clone"));
        let path = |p: &Path| p.to_str().unwrap().to_string();
        git(
            root,
            root,
            &["clone", "-q", "--bare", &path(&first), &path(&remote)],
        );
        git(root, root, &["clone", "-q", &path(&remote), &path(&clone)]);
        (remote, clone, pushed)
    }

    /// Scenario: A clone has one commit more than its remote, on a branch of its own. The agent's host clones the remote, adds the commit from the bundle and checks it out on that branch; nothing of the bundle or the half-made checkout is left beside it, git has an identity to commit with, and making it again leaves the agent's own changes alone.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_the_host_clones_the_remote_and_adds_the_unpushed_commits() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (remote, clone, pushed) = remote_and_clone(&root);
        git(&clone, &root, &["checkout", "-q", "-b", "feature/x"]);
        let local = commit(&clone, &root, "local.txt");
        // The gateway's URL stands for the remote's path here.
        git(
            &clone,
            &root,
            &[
                "remote",
                "set-url",
                "origin",
                "https://h.test/o/project.git",
            ],
        );
        let mut plan = planned(&clone);
        assert!(plan.bundle.is_some());
        plan.spec.url = Some(remote.to_str().unwrap().into());
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();

        let said = made(&work, &mut plan).expect("checked out");
        assert!(!said.is_empty(), "the pane is told what happens");
        let at = work.join("project");
        assert_eq!(git(&at, &root, &["rev-parse", "HEAD"]), local);
        assert_eq!(git(&at, &root, &["branch", "--show-current"]), "feature/x");
        assert_eq!(git(&at, &root, &["status", "--porcelain"]), "");
        assert_eq!(git(&at, &root, &["rev-parse", "origin/main"]), pushed);
        assert_eq!(
            git(
                &at,
                &root,
                &["for-each-ref", "--format=%(refname)", "refs/heads"]
            ),
            "refs/heads/feature/x",
            "no branch the person did not have"
        );
        assert!(at.join("pushed.txt").exists() && at.join("local.txt").exists());
        assert!(!git(&at, &root, &["config", "--local", "user.email"]).is_empty());
        let beside: Vec<_> = std::fs::read_dir(&work)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(beside, ["project"]);

        std::fs::write(at.join("local.txt"), "the agent's").unwrap();
        made(&work, &mut planned_again(&plan)).expect("kept");
        assert_eq!(
            std::fs::read_to_string(at.join("local.txt")).unwrap(),
            "the agent's"
        );
    }

    fn planned_again(plan: &CheckoutPlan) -> CheckoutPlan {
        let mut spec = plan.spec.clone();
        spec.bundle = None;
        CheckoutPlan {
            spec,
            bundle: None,
            repo: plan.repo.clone(),
        }
    }

    /// Scenario: A repository with no remote arrives whole in the bundle; a branch that is already pushed needs no bundle and follows its remote branch; and a detached HEAD is checked out detached.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_the_host_checks_out_with_and_without_a_remote() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();

        let solo = root.join("solo");
        std::fs::create_dir(&solo).unwrap();
        git(&solo, &root, &["init", "-q", "-b", "main"]);
        commit(&solo, &root, "a.txt");
        let last = commit(&solo, &root, "b.txt");
        made(&work, &mut planned(&solo)).expect("checked out");
        let at = work.join("solo");
        assert_eq!(git(&at, &root, &["rev-parse", "main"]), last);
        assert_eq!(git(&at, &root, &["rev-list", "--count", "HEAD"]), "2");
        assert_eq!(git(&at, &root, &["remote"]), "");

        let (remote, clone, pushed) = remote_and_clone(&root);
        git(
            &clone,
            &root,
            &["remote", "set-url", "origin", "https://h.test/o/pushed.git"],
        );
        let mut plan = planned(&clone);
        assert!(plan.bundle.is_none());
        plan.spec.url = Some(remote.to_str().unwrap().into());
        made(&work, &mut plan).expect("checked out");
        let at = work.join("pushed");
        assert_eq!(
            git(
                &at,
                &root,
                &["rev-parse", "--abbrev-ref", "main@{upstream}"]
            ),
            "origin/main"
        );

        git(&clone, &root, &["checkout", "-q", "--detach"]);
        let mut plan = planned(&clone);
        plan.spec.url = Some(remote.to_str().unwrap().into());
        plan.spec.name = "detached".into();
        made(&work, &mut plan).expect("checked out");
        let at = work.join("detached");
        assert_eq!(git(&at, &root, &["rev-parse", "HEAD"]), pushed);
        assert_eq!(git(&at, &root, &["branch", "--show-current"]), "");
    }

    /// Scenario: A project whose repository uses SHA-256 is checked out on a host whose git defaults to SHA-1: once whole from the bundle, once from its remote plus the bundle of its unpushed commit. Each checkout is a SHA-256 repository at the project's commit.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_sha256_project_is_checked_out_in_its_own_object_format() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();
        let init = ["init", "-q", "-b", "main", "--object-format=sha256"];

        let solo = root.join("solo");
        std::fs::create_dir(&solo).unwrap();
        git(&solo, &root, &init);
        let last = commit(&solo, &root, "a.txt");
        assert_eq!(last.len(), 64);
        made(&work, &mut planned(&solo)).expect("checked out from the bundle");
        let at = work.join("solo");
        assert_eq!(git(&at, &root, &["rev-parse", "HEAD"]), last);
        assert_eq!(
            git(&at, &root, &["rev-parse", "--show-object-format"]),
            "sha256"
        );

        let first = root.join("first");
        std::fs::create_dir(&first).unwrap();
        git(&first, &root, &init);
        commit(&first, &root, "pushed.txt");
        let (remote, clone) = (root.join("remote.git"), root.join("clone"));
        let path = |p: &Path| p.to_str().unwrap().to_string();
        git(
            &root,
            &root,
            &["clone", "-q", "--bare", &path(&first), &path(&remote)],
        );
        git(
            &root,
            &root,
            &["clone", "-q", &path(&remote), &path(&clone)],
        );
        let local = commit(&clone, &root, "local.txt");
        git(
            &clone,
            &root,
            &["remote", "set-url", "origin", "https://h.test/o/sha.git"],
        );
        let mut plan = planned(&clone);
        assert!(plan.bundle.is_some());
        plan.spec.url = Some(path(&remote));
        made(&work, &mut plan).expect("checked out from the remote");
        let at = work.join("sha");
        assert_eq!(git(&at, &root, &["rev-parse", "HEAD"]), local);
        assert_eq!(
            git(&at, &root, &["rev-parse", "--show-object-format"]),
            "sha256"
        );
    }

    /// Scenario: The remote cannot be cloned; then one no longer has the commit to check out. Each time the checkout fails with a reason a person can act on (git's own words, or which commit is missing), and leaves nothing in the work folder.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_checkout_that_fails_says_why_and_leaves_nothing() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (remote, clone, _) = remote_and_clone(&root);
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();
        let mut plan = planned_again(&planned(&clone));
        plan.spec.url = Some(root.join("gone.git").to_str().unwrap().into());
        let why = made(&work, &mut plan).unwrap_err();
        assert!(why.contains("gone.git"), "{why}");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);

        plan.spec.url = Some(remote.to_str().unwrap().into());
        plan.spec.commit = "0123456789abcdef0123456789abcdef01234567".into();
        let why = made(&work, &mut plan).unwrap_err();
        assert!(
            why.contains("0123456789ab") && why.contains("git fetch"),
            "{why}"
        );
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
    }

    /// A person's repository with one commit, and its checkout on an
    /// agent's host: the repository, the host's work folder, the checkout
    /// and the seed commit.
    fn with_agent(root: &Path) -> (PathBuf, PathBuf, PathBuf, String) {
        let repo = root.join("proj");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, root, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), "target\n").unwrap();
        let seed = commit(&repo, root, "a.txt");
        let work = root.join("work");
        std::fs::create_dir(&work).unwrap();
        made(&work, &mut planned(&repo)).unwrap();
        (repo, work.clone(), work.join("proj"), seed)
    }

    /// The host's answer, its bundle in a file.
    fn answer(
        work: &Path,
        root: &Path,
        have: &[String],
        max: u64,
    ) -> Result<(Returned, Option<PathBuf>), String> {
        let ask = WorkAsk {
            req: 7,
            have: have.to_vec(),
            max,
        };
        let mut out = Vec::new();
        give_back(work, "proj", &ask, &mut out)?;
        let end = out.iter().position(|b| *b == b'\n').unwrap();
        let returned: Returned = serde_json::from_slice(&out[..end]).unwrap();
        assert_eq!(returned.req, 7);
        let rest = &out[end + 1..];
        assert_eq!(returned.bundle.unwrap_or(0), rest.len() as u64);
        let file = returned.bundle.map(|_| {
            let file = root.join("returned.bundle");
            std::fs::write(&file, rest).unwrap();
            file
        });
        Ok((returned, file))
    }

    /// One whole return into `repo`: the refs' names under the prefix, and
    /// whether a bundle was needed.
    fn back(
        repo: &Path,
        work: &Path,
        root: &Path,
        prefix: &str,
        seed: &str,
    ) -> (Vec<String>, bool) {
        let mut have: Vec<String> = saved_work::list(repo, prefix)
            .unwrap()
            .into_iter()
            .map(|r| r.commit)
            .collect();
        have.push(seed.to_string());
        let (returned, bundle) = answer(work, root, &have, DEFAULT_MAX_BUNDLE).unwrap();
        let refs = saved_work::keep(repo, prefix, &returned, bundle.as_deref(), &have).unwrap();
        let names = refs
            .iter()
            .map(|r| r.name.strip_prefix(prefix).unwrap().to_string())
            .collect();
        (names, bundle.is_some())
    }

    /// The limits a return is read in under in production.
    const LIMITS: saved_work::Limits = saved_work::Limits {
        bytes: DEFAULT_MAX_BUNDLE,
        objects: saved_work::MAX_OBJECTS,
        memory: None,
    };

    /// Scenario: Two decks each run an agent in a pane both call `p`, on the same project. Both first saves choose where to keep the work before either writes, so both choose the same refs. Each agent's commit is still kept after both saves, under refs of its own.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_two_first_saves_that_choose_one_place_keep_both_agents_work() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, work, at, seed) = with_agent(&root);
        let other = root.join("other");
        std::fs::create_dir(&other).unwrap();
        made(&other, &mut planned(&repo)).unwrap();
        let a = commit(&at, &root, "a-only.txt");
        let b = commit(&other.join("proj"), &root, "b-only.txt");
        let bound = crate::substrate::work::Bound {
            stop: Default::default(),
            until: std::time::Instant::now() + std::time::Duration::from_secs(60),
        };
        let (first, mut have_a, _) = saved_work::prepare(&repo, "p", None, &bound).unwrap();
        let (second, mut have_b, _) = saved_work::prepare(&repo, "p", None, &bound).unwrap();
        assert_eq!(first, second, "both chose before either wrote");
        have_a.push(seed.clone());
        have_b.push(seed.clone());

        let place = |prefix| saved_work::Place::First {
            prefix,
            pane: "p",
            seed: &seed,
        };
        let (returned, bundle) = answer(&work, &root, &have_a, DEFAULT_MAX_BUNDLE).unwrap();
        let saved_a = saved_work::keep_at(
            &repo,
            place(&first),
            &returned,
            bundle.as_deref(),
            &have_a,
            LIMITS,
        )
        .unwrap();
        let (returned, bundle) = answer(&other, &root, &have_b, DEFAULT_MAX_BUNDLE).unwrap();
        let saved_b = saved_work::keep_at(
            &repo,
            place(&second),
            &returned,
            bundle.as_deref(),
            &have_b,
            LIMITS,
        )
        .unwrap();
        assert_eq!(saved_a.prefix.as_deref(), Some(first.as_str()));
        let moved = saved_b.prefix.expect("the second save is kept");
        assert_ne!(moved, first, "the second save moved to a place of its own");
        let names = |saved: &[saved_work::SavedRef], prefix: &str| {
            saved
                .iter()
                .map(|r| r.name.strip_prefix(prefix).unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&saved_a.refs, &first),
            ["main"],
            "the claim is not shown"
        );
        assert_eq!(names(&saved_b.refs, &moved), ["main"]);

        let kept = |commit: &str| {
            saved_work::list(&repo, saved_work::ROOT)
                .unwrap()
                .into_iter()
                .filter(|r| r.commit == commit && r.name.ends_with("/main"))
                .map(|r| r.name)
                .collect::<Vec<_>>()
        };
        let (kept_a, kept_b) = (kept(&a), kept(&b));
        assert_eq!(kept_a.len(), 1, "agent A's branch is kept: {kept_a:?}");
        assert_eq!(kept_b.len(), 1, "agent B's branch is kept: {kept_b:?}");
        assert_ne!(kept_a, kept_b);
    }

    /// Scenario: An agent commits on its branch, edits a file and adds another without committing. Its work comes back: the branch and a commit of the uncommitted changes, the new file included and an ignored one not, are in the person's repository under the agent's own refs, while their branch, index and files, and the agent's own repository and index, are as they were. Asked again with nothing new, no bundle is sent. Once the agent commits everything, the uncommitted changes' ref is gone.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_an_agents_work_comes_back_as_refs_of_its_own() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, work, at, seed) = with_agent(&root);
        commit(&at, &root, "b.txt");
        std::fs::write(at.join("a.txt"), "changed").unwrap();
        std::fs::write(at.join("new.txt"), "new").unwrap();
        std::fs::create_dir(at.join("target")).unwrap();
        std::fs::write(at.join("target/built"), "built").unwrap();
        std::fs::write(repo.join("mine.txt"), "mine").unwrap();
        let state = |dir: &Path| {
            (
                git(dir, &root, &["status", "--porcelain", "--ignored"]),
                git(dir, &root, &["for-each-ref", "refs/heads", "refs/work"]),
                git(dir, &root, &["rev-parse", "HEAD"]),
            )
        };
        let (mine, theirs) = (state(&repo), state(&at));
        let prefix = saved_work::prefix_for(&repo, "p.1").unwrap();
        assert_eq!(prefix, "refs/dot-agent-deck/substrate/p_1/");
        let (refs, sent) = back(&repo, &work, &root, &prefix, &seed);
        assert_eq!((refs, sent), (vec!["main".into(), "wip".into()], true));
        let show = |what: &str| git(&repo, &root, &["show", &format!("{prefix}{what}")]);
        assert_eq!(show("main:b.txt"), "b.txt");
        assert_eq!(
            (show("wip:a.txt"), show("wip:new.txt")),
            ("changed".into(), "new".into())
        );
        assert_eq!(
            git(
                &repo,
                &root,
                &["ls-tree", "--name-only", &format!("{prefix}wip")]
            ),
            ".gitignore\na.txt\nb.txt\nnew.txt"
        );
        assert_eq!((state(&repo), state(&at)), (mine, theirs));
        assert!(!repo.join(".git/FETCH_HEAD").exists());
        assert_eq!(
            std::fs::read_dir(&work).unwrap().count(),
            1,
            "nothing is left beside"
        );

        let (refs, sent) = back(&repo, &work, &root, &prefix, &seed);
        assert_eq!((refs, sent), (vec!["main".into(), "wip".into()], false));

        commit(&at, &root, "c.txt");
        let (refs, sent) = back(&repo, &work, &root, &prefix, &seed);
        assert_eq!((refs, sent), (vec!["main".into()], true));
        assert_eq!(show("main:new.txt"), "new");
        // The next agent in that pane keeps its work apart.
        assert_eq!(
            saved_work::prefix_for(&repo, "p.1").unwrap(),
            "refs/dot-agent-deck/substrate/p_1-2/"
        );
    }

    /// Scenario: The agent works on a branch named `wip`, then leaves every branch, then deletes a branch `x` and makes `x/y`. Each comes back under a name of its own, and the deck's ref for uncommitted changes never stands for the branch.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_branches_never_collide_with_the_decks_own_names() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, work, at, seed) = with_agent(&root);
        let prefix = saved_work::prefix_for(&repo, "p").unwrap();
        git(&at, &root, &["checkout", "-q", "-b", "wip"]);
        commit(&at, &root, "b.txt");
        git(&at, &root, &["branch", "x"]);
        git(&at, &root, &["checkout", "-q", "--detach"]);
        commit(&at, &root, "c.txt");
        let (refs, _) = back(&repo, &work, &root, &prefix, &seed);
        assert_eq!(refs, ["HEAD", "heads/wip", "main", "x"]);
        git(&at, &root, &["branch", "-D", "-q", "x"]);
        git(&at, &root, &["branch", "x/y"]);
        git(&at, &root, &["checkout", "-q", "wip"]);
        git(&at, &root, &["branch", "-D", "-q", "main"]);
        let (refs, _) = back(&repo, &work, &root, &prefix, &seed);
        assert_eq!(
            refs,
            ["HEAD", "heads/wip", "main", "x/y"],
            "a deleted branch stays"
        );
    }

    /// Scenario: The agent leaves a large file uncommitted, past the deck's limit: its commits still come back, and the answer says the uncommitted changes did not. Once the large file is committed, the return is refused and names the setting.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_uncommitted_changes_past_the_limit_do_not_hold_back_the_commits() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (_repo, work, at, seed) = with_agent(&root);
        commit(&at, &root, "b.txt");
        let mut x = 1u64;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 56) as u8
        })
        .take(200_000)
        .collect();
        std::fs::write(at.join("big"), noise).unwrap();
        let have = [seed];
        let (returned, bundle) = answer(&work, &root, &have, 100_000).unwrap();
        assert!(returned.uncommitted_too_large && returned.uncommitted.is_none());
        assert!(bundle.is_some());
        commit(&at, &root, "c.txt");
        let refused = answer(&work, &root, &have, 100_000).unwrap_err();
        assert!(refused.contains("checkout.max_bundle"), "{refused}");
    }

    /// Scenario: An agent's host sends an answer that names a commit it does not send, a bundle holding a ref it did not announce, a branch name that climbs out of the agent's refs, or a commit git finds malformed. Each is refused, and the person's repository has no new ref.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_an_answer_that_lies_changes_no_ref() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, work, at, seed) = with_agent(&root);
        let made = commit(&at, &root, "b.txt");
        let have = [seed.clone()];
        let before = git(&repo, &root, &["for-each-ref"]);
        let prefix = saved_work::prefix_for(&repo, "p").unwrap();
        let keep = |returned: &Returned, bundle: Option<&Path>| {
            saved_work::keep(&repo, &prefix, returned, bundle, &have).unwrap_err()
        };
        let (honest, bundle) = answer(&work, &root, &have, DEFAULT_MAX_BUNDLE).unwrap();
        let bundle = bundle.unwrap();

        let why = keep(&honest, None);
        assert!(why.contains("left out"), "{why}");
        let mut other = honest.clone();
        other.branches[0].name = "elsewhere".into();
        let why = keep(&other, Some(&bundle));
        assert!(why.contains("did not announce"), "{why}");
        let mut wrong = honest.clone();
        wrong.branches[0].commit = "--all".into();
        let why = keep(&wrong, Some(&bundle));
        assert!(why.contains("not a commit"), "{why}");
        // In the deck's repository already, under a name that leaves it.
        let mut climbs = Returned::default();
        climbs.branches.push(ReturnedBranch {
            name: "../../../heads/main".into(),
            commit: seed.clone(),
        });
        keep(&climbs, None);

        // A commit with no author, which git itself would not make.
        let tree = git(&at, &root, &["rev-parse", "HEAD^{tree}"]);
        let raw = root.join("raw");
        std::fs::write(&raw, format!("tree {tree}\nparent {made}\n\nno author\n")).unwrap();
        let bad = git(
            &at,
            &root,
            &[
                "hash-object",
                "-t",
                "commit",
                "-w",
                "--literally",
                raw.to_str().unwrap(),
            ],
        );
        git(&at, &root, &["update-ref", "refs/heads/main", &bad]);
        let (returned, bundle) = answer(&work, &root, &have, DEFAULT_MAX_BUNDLE).unwrap();
        let why = keep(&returned, bundle.as_deref());
        assert!(why.contains("could not keep"), "{why}");
        assert_eq!(git(&repo, &root, &["for-each-ref"]), before);
    }

    /// Scenario: An agent's host answers with branch names git would not take: ones that carry a second command or a destination of their own (a NUL, a colon), that climb out of the agent's refs, or that git refuses for any other reason. Each answer is refused for its name, and no ref of the person's repository is made, moved or deleted.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_branch_name_git_would_not_take_reaches_no_ref() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, _work, _at, seed) = with_agent(&root);
        // The person's branch is past the seed, so moving it there shows.
        commit(&repo, &root, "mine.txt");
        let before = git(&repo, &root, &["for-each-ref"]);
        let prefix = saved_work::prefix_for(&repo, "p").unwrap();
        let have = [seed.clone()];
        let mut names: Vec<String> = [
            "../../../heads/main",
            "a:refs/heads/main",
            "refs/heads/main:refs/heads/main",
            "a..b",
            "a/../b",
            "-a",
            "HEAD",
            "@{-1}",
            "a@{1}",
            "",
            "/a",
            "a/",
            "a//b",
            ".a",
            "a/.b",
            "a.",
            "a.lock",
            "a.lock/b",
            "a b",
            "a\tb",
            "a\nb",
            "a\u{1}b",
            "a\u{7f}b",
            "a~1",
            "a^",
            "a?",
            "a*",
            "a[b",
            "a\\b",
        ]
        .map(String::from)
        .to_vec();
        // First: the ones that name a command of their own.
        names.insert(0, format!("a\0{seed}\0\0update refs/heads/main"));
        names.insert(1, format!("a\0{seed}\0\0update refs/heads/made"));
        for name in names {
            let mut returned = Returned::default();
            returned.branches.push(ReturnedBranch {
                name: name.clone(),
                commit: seed.clone(),
            });
            let why = saved_work::keep(&repo, &prefix, &returned, None, &have);
            assert_eq!(git(&repo, &root, &["for-each-ref"]), before, "{name:?}");
            let why = why.expect_err(&format!("{name:?} is refused"));
            assert!(why.contains("branch name"), "{name:?}: {why}");
        }
    }

    /// Scenario: An agent's host sends a bundle that holds its branch twice, the second time under a name with a destination in it (`main:refs/heads/pwned`), and an answer that announces both. The answer is refused, and the person's repository has no branch of that name nor any other new ref.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_bundle_cannot_name_where_its_commits_go() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, work, at, seed) = with_agent(&root);
        commit(&at, &root, "b.txt");
        let before = git(&repo, &root, &["for-each-ref"]);
        let prefix = saved_work::prefix_for(&repo, "p").unwrap();
        let have = [seed];
        let (mut returned, bundle) = answer(&work, &root, &have, DEFAULT_MAX_BUNDLE).unwrap();
        let bundle = bundle.unwrap();
        let commit = returned.branches[0].commit.clone();
        let bytes = std::fs::read(&bundle).unwrap();
        let line = format!("{commit} refs/work/heads/main\n");
        let at = bytes
            .windows(line.len())
            .position(|w| w == line.as_bytes())
            .unwrap();
        let mut both = bytes[..at + line.len()].to_vec();
        both.extend(format!("{commit} refs/work/heads/main:refs/heads/pwned\n").into_bytes());
        both.extend(&bytes[at + line.len()..]);
        std::fs::write(&bundle, both).unwrap();
        returned.branches.push(ReturnedBranch {
            name: "main:refs/heads/pwned".into(),
            commit,
        });
        let kept = saved_work::keep(&repo, &prefix, &returned, Some(&bundle), &have);
        assert_eq!(git(&repo, &root, &["for-each-ref"]), before);
        let why = kept.unwrap_err();
        assert!(why.contains("branch name"), "{why}");
    }

    /// Scenario: An agent's uncommitted changes and a branch `x` were saved. It commits the changes and replaces `x` with `x/y`, whose work `x` is no part of, but the next save cannot move one ref. The save fails and every commit saved before is still under the agent's refs. Once the ref can move, the save goes through, the uncommitted changes' ref is gone, and the replaced branch's commit is still there.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_save_that_fails_loses_nothing_saved_before() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, work, at, seed) = with_agent(&root);
        let prefix = saved_work::prefix_for(&repo, "p").unwrap();
        git(&at, &root, &["checkout", "-q", "-b", "x"]);
        let replaced = commit(&at, &root, "x.txt");
        git(&at, &root, &["checkout", "-q", "main"]);
        commit(&at, &root, "b.txt");
        std::fs::write(at.join("left.txt"), "left").unwrap();
        let (refs, _) = back(&repo, &work, &root, &prefix, &seed);
        assert_eq!(refs, ["main", "wip", "x"]);
        let saved = |repo: &Path| -> Vec<String> {
            let refs = saved_work::list(repo, &prefix).unwrap();
            refs.into_iter().map(|r| r.commit).collect()
        };
        let before = saved(&repo);

        commit(&at, &root, "c.txt");
        git(&at, &root, &["branch", "-D", "-q", "x"]);
        git(&at, &root, &["branch", "x/y"]);
        let mut have = before.clone();
        have.push(seed.clone());
        let (returned, bundle) = answer(&work, &root, &have, DEFAULT_MAX_BUNDLE).unwrap();
        let held = repo.join(".git").join(format!("{prefix}main.lock"));
        std::fs::write(&held, "").unwrap();
        let keep = || saved_work::keep(&repo, &prefix, &returned, bundle.as_deref(), &have);
        let why = keep().unwrap_err();
        assert!(why.contains("could not keep"), "{why}");
        let now = saved(&repo);
        for commit in &before {
            assert!(now.contains(commit), "{commit} is gone from {now:?}");
        }

        std::fs::remove_file(&held).unwrap();
        keep().unwrap();
        let refs = saved_work::list(&repo, &prefix).unwrap();
        let named = |name: &str| refs.iter().any(|r| r.name == format!("{prefix}{name}"));
        assert!(named("main") && named("x/y") && !named("wip"), "{refs:?}");
        assert!(refs.iter().any(|r| r.commit == replaced), "{refs:?}");
    }

    /// A return of the agent's commit of three files into `repo`, ready to
    /// keep: what it says, its bundle, what the host was told the deck has,
    /// and the prefix.
    fn three_files(root: &Path) -> (PathBuf, Returned, PathBuf, Vec<String>, String) {
        let (repo, work, at, seed) = with_agent(root);
        for file in ["x.txt", "y.txt", "z.txt"] {
            std::fs::write(at.join(file), file).unwrap();
        }
        git(&at, root, &["add", "-A"]);
        git(&at, root, &["commit", "-q", "-m", "three"]);
        let prefix = saved_work::prefix_for(&repo, "p").unwrap();
        let have = vec![seed];
        let (returned, bundle) = answer(&work, root, &have, DEFAULT_MAX_BUNDLE).unwrap();
        (repo, returned, bundle.unwrap(), have, prefix)
    }

    /// Scenario: An agent's work comes back with more git objects than the deck reads back at once, or with a pack larger than the limit it was sent under. Either is refused with why, and no ref of the agent's moves.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_a_return_past_the_limits_is_refused_with_why() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, returned, bundle, have, prefix) = three_files(&root);
        let before = git(&repo, &root, &["for-each-ref"]);
        let limits = |bytes, objects| saved_work::Limits {
            bytes,
            objects,
            memory: None,
        };
        let why = saved_work::keep_within(
            &repo,
            &prefix,
            &returned,
            Some(&bundle),
            &have,
            limits(DEFAULT_MAX_BUNDLE, 2),
        )
        .unwrap_err();
        assert!(why.contains("objects"), "{why}");
        assert_eq!(git(&repo, &root, &["for-each-ref"]), before);
        let why = saved_work::keep_within(
            &repo,
            &prefix,
            &returned,
            Some(&bundle),
            &have,
            limits(64, saved_work::MAX_OBJECTS),
        )
        .unwrap_err();
        assert!(why.contains("checkout.max_bundle"), "{why}");
        assert_eq!(git(&repo, &root, &["for-each-ref"]), before);
        saved_work::keep_within(
            &repo,
            &prefix,
            &returned,
            Some(&bundle),
            &have,
            limits(DEFAULT_MAX_BUNDLE, saved_work::MAX_OBJECTS),
        )
        .unwrap();
        assert_ne!(git(&repo, &root, &["for-each-ref"]), before, "control");
    }

    /// Scenario: The agent's pane closes while its work is being read into the person's repository. Nothing more is read, and no ref of the agent's moves.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_work_read_back_for_a_pane_that_closed_moves_no_ref() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let (repo, returned, bundle, have, prefix) = three_files(&root);
        let before = git(&repo, &root, &["for-each-ref"]);
        let bound = crate::substrate::work::Bound {
            stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            until: std::time::Instant::now() + std::time::Duration::from_secs(300),
        };
        let kept = crate::substrate::work::within(&bound, || {
            saved_work::keep(&repo, &prefix, &returned, Some(&bundle), &have)
        });
        let why = kept.unwrap_err();
        assert!(why.contains("closed"), "{why}");
        assert_eq!(git(&repo, &root, &["for-each-ref"]), before);
    }
}

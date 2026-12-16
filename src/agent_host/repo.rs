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

use crate::agent_link::frame::Checkout;

/// What the host asks of the child: make `checkout` in `work`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Request {
    pub work: PathBuf,
    pub checkout: Checkout,
}

/// The identity of a commit the agent makes when nothing else names one: the
/// deck sends no name or address of the person's, and without any git
/// refuses to commit.
const DEFAULT_IDENTITY: [(&str, &str); 2] = [
    ("user.name", "DOT Deck agent"),
    ("user.email", "agent@dot-agent-deck.invalid"),
];

/// `dot-agent-deck agent-host-git <request>`.
pub fn run(request: &str) -> Result<(), String> {
    let Request { work, checkout } =
        serde_json::from_str(request).map_err(|e| format!("not a git request: {e}"))?;
    let mut stdout = std::io::stdout();
    check_out(
        &work,
        &checkout,
        &mut std::io::stdin().lock(),
        &mut |line| {
            let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
        },
    )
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
    let out = crate::git_env::git_at(dir)
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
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
    Err(format!("git {}: {why}{hint}", args[0]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_env::fixture_git;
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
}

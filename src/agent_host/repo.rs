//! PRD #2662 M5b: the agent host's git, on the agent's own files.
//!
//! The repository an agent works on belongs to the agent: its files, its
//! `.git/config`, its hooks and its filters. So the host never runs git there
//! with its own rights. It runs `dot-agent-deck agent-host-git`
//! ([`super::checkout`] starts it, dropped to the agent's user when the host
//! is root, with the agent's environment and nothing else), and this module
//! is what that child does. Its request is JSON in its argument; what it says
//! goes to stdout, one line each ([`Said`]), and why it failed to stderr.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::agent_link::frame::{BranchReport, Checkout, NewBranches, RepositoryQuestion};

/// What the host asks of the child, in the folder `work`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Request {
    pub work: PathBuf,
    pub job: Job,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Job {
    /// Clone a repository for the agent to work in ([`check_out`]).
    CheckOut(Checkout),
    /// PRD #2662 M9f: answer a question about a repository, as one line of
    /// JSON, checking nothing out ([`super::repo_read::read`]).
    Read(RepositoryQuestion),
}

/// What the child says while it clones, each one line of JSON.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    /// For the agent's pane.
    Line(String),
    /// For the deck.
    Branches(BranchReport),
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
    let Request { work, job } =
        serde_json::from_str(request).map_err(|e| format!("not a git request: {e}"))?;
    let mut stdout = std::io::stdout();
    match job {
        Job::CheckOut(checkout) => check_out(&work, &checkout, &mut |said| {
            let said = serde_json::to_string(&said).unwrap_or_default();
            let _ = writeln!(stdout, "{said}").and_then(|()| stdout.flush());
        }),
        Job::Read(question) => {
            let contents = super::repo_read::read(&work, &question).map_err(|e| guarded(&e))?;
            serde_json::to_writer(&mut stdout, &contents).map_err(|e| e.to_string())
        }
    }
}

/// Clone `checkout` to `work/<name>`. It is made beside that name and renamed
/// over it, so a folder at the name is a whole clone; one that is there
/// already is the agent's, and is left as it is.
pub fn check_out(
    work: &Path,
    checkout: &Checkout,
    say: &mut dyn FnMut(Said),
) -> Result<(), String> {
    // PRD #2662 M9a audit 1: nothing it says, git's words included, carries
    // a value shaped like a credential.
    let mut say = |said: Said| {
        say(match said {
            Said::Line(line) => Said::Line(guarded(&line)),
            branches => branches,
        })
    };
    make(work, checkout, &mut say).map_err(|why| guarded(&why))
}

/// What stands for a word [`guarded`] hides.
pub const HIDDEN: &str = "(a value that looks like a credential)";

/// `text` with each word that looks like a credential
/// ([`crate::substrate::repository::holds_credential`]), and who an address
/// signs in as, replaced by [`HIDDEN`]: the deck refuses such a URL, branch
/// or subdirectory before it is sent, and the host checks again what it
/// prints.
pub fn guarded(text: &str) -> String {
    let text = without_user_information(text);
    let token =
        |c: char| c.is_ascii_graphic() && !matches!(c, '\'' | '"' | '`' | '(' | ')' | '<' | '>');
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(start) = rest.find(token) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c: char| !token(c)).unwrap_or(rest.len());
        let word = &rest[..end];
        if crate::substrate::repository::holds_credential(word) {
            out.push_str(HIDDEN);
        } else {
            out.push_str(word);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// `text` with what stands between `//` and the `@` before a host, each plain
/// or percent-escaped, replaced by [`HIDDEN`]. It may hold any other
/// character, a quote included, but those that end it in an address.
fn without_user_information(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    // Where the first of `marks` in `text[from..to]` starts and ends.
    let first = |from: usize, to: usize, marks: &[&str]| {
        let found = marks.iter().filter_map(|mark| {
            let at = from + lower[from..to].find(mark)?;
            Some((at, at + mark.len()))
        });
        found.min()
    };
    let (mut out, mut from) = (String::with_capacity(text.len()), 0);
    while let Some((_, start)) = first(from, text.len(), &["//", "%2f%2f"]) {
        let end =
            first(start, text.len(), &["/", "%2f", "?", "#"]).map_or(text.len(), |(at, _)| at);
        let end = lower[start..end]
            .find(char::is_whitespace)
            .map_or(end, |at| start + at);
        let at = ["@", "%40"]
            .iter()
            .filter_map(|at| lower[start..end].rfind(at));
        out.push_str(&text[from..start]);
        from = start;
        if let Some(at) = at.max() {
            out.push_str(HIDDEN);
            from += at;
        }
    }
    out.push_str(&text[from..]);
    out
}

fn make(work: &Path, checkout: &Checkout, say: &mut dyn FnMut(Said)) -> Result<(), String> {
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
    clone(&made, beside.path(), checkout, say)?;
    std::fs::rename(&made, &at).or_else(|e| {
        // Another clone of the same repository got there first.
        if std::fs::symlink_metadata(&at).is_ok() {
            Ok(())
        } else {
            Err(format!("{}: {e}", at.display()))
        }
    })
}

/// The name a checkout being made starts with.
const HALF_MADE: &str = ".dad-checkout-";

/// Clone `checkout` to `made`, a new folder in `beside`.
fn clone(
    made: &Path,
    beside: &Path,
    checkout: &Checkout,
    say: &mut dyn FnMut(Said),
) -> Result<(), String> {
    say(Said::Line(format!("cloning {}", checkout.url)));
    let at = made.to_string_lossy().into_owned();
    let mut args = vec!["clone", "--quiet"];
    if let Some(branch) = &checkout.branch {
        args.extend(["--branch", branch]);
    }
    args.extend(["--", &checkout.url, &at]);
    git(beside, &args)?;
    // PRD #2662 M9f: every agent of a team works from the commit that was
    // approved, wherever the branch is by now. Asked for by name when the
    // branch was moved off it.
    if let Some(commit) = &checkout.commit {
        let reset = || git(made, &["reset", "--quiet", "--hard", commit]);
        if reset().is_err() {
            git(made, &["fetch", "--quiet", "--no-tags", "origin", commit])
                .and_then(|_| reset())
                .map_err(|why| {
                    format!("the commit this start was approved for, {commit}, is gone from the repository: start it again ({why})")
                })?;
        }
    }
    if let Some(subdir) = &checkout.subdir
        && !made.join(subdir).is_dir()
    {
        return Err(format!("the repository has no folder {subdir:?}"));
    }
    for (key, value) in DEFAULT_IDENTITY {
        git(made, &["config", "--local", key, value])?;
    }
    if let Some(new) = &checkout.new_branches {
        create(made, new, say)?;
    }
    // A repository with no commit yet has nothing to name.
    if let (Ok(commit), Ok(branch)) = (
        git(made, &["rev-parse", "--short=12", "HEAD"]),
        git(made, &["rev-parse", "--abbrev-ref", "HEAD"]),
    ) {
        say(Said::Line(format!("checked out {branch} at {commit}")));
    }
    Ok(())
}

/// The most of git's own words in the reason [`create`] gives.
const MAX_SAID: usize = 600;

/// The first line of the commit that `branch` of the run `run` starts with.
fn start_of(run: &str, branch: &str) -> String {
    format!("Start of DOT Deck run {run}: {branch}")
}

/// PRD #2662 M9f: create the branches `new` in the repository `made` was
/// cloned from: all of them, each new there, or none. Each starts with a
/// commit of its own that names the run and the branch, so a host that takes
/// the place of a lost one knows which are the run's: a branch that somebody
/// else made again under a name of the run's has no such commit, unless it
/// was made from work of the run's that has it. The clone stays where it is:
/// the agent starts from the files that were approved, and changes branch
/// itself.
///
/// `say` is told what is known of each branch as it becomes known, and that
/// nothing is before the push, which can be the last thing this host does.
fn create(made: &Path, new: &NewBranches, say: &mut dyn FnMut(Said)) -> Result<(), String> {
    let fetched = |branch: &str| {
        let head = format!("refs/heads/{branch}");
        git(made, &["fetch", "--quiet", "--no-tags", "origin", &head])?;
        git(made, &["rev-parse", "FETCH_HEAD"])
    };
    let starts = || {
        // The base's on the approved commit, each worker's on the base's.
        let mut on = match &new.from {
            None => git(made, &["rev-parse", "HEAD"])?,
            Some(base) => fetched(base)?,
        };
        let mut starts = Vec::new();
        for (at, name) in new.names.iter().enumerate() {
            let (tree, message) = (format!("{on}^{{tree}}"), start_of(&new.run, name));
            let start = git(made, &["commit-tree", &tree, "-p", &on, "-m", &message])?;
            if at == 0 {
                on.clone_from(&start);
            }
            starts.push(start);
        }
        Ok::<_, String>(starts)
    };
    let head = |name: &String| format!("refs/heads/{name}");
    let mut pushed = false;
    let created = starts().and_then(|starts| {
        say(Said::Branches(BranchReport {
            unsure: new.names.clone(),
            ..BranchReport::default()
        }));
        pushed = true;
        let mut args = vec!["push".to_string(), "--quiet".into(), "--atomic".into()];
        // Nothing expected there: a branch of the name refuses them all.
        let leases = new.names.iter().map(head);
        args.extend(leases.map(|head| format!("--force-with-lease={head}:")));
        args.push("origin".into());
        let all = new.names.iter().zip(starts);
        args.extend(all.map(|(name, start)| format!("{start}:{}", head(name))));
        git(made, &args.iter().map(String::as_str).collect::<Vec<_>>())
    });
    let Err(why) = created else {
        say(Said::Branches(BranchReport {
            created: new.names.clone(),
            ..BranchReport::default()
        }));
        return Ok(());
    };
    let is_ours = |name: &String| {
        fetched(name)?;
        let said = git(made, &["log", "--format=%s", "HEAD..FETCH_HEAD"])?;
        let start = start_of(&new.run, name);
        Ok::<_, String>(said.lines().any(|line| line == start))
    };
    let found = || {
        let heads: Vec<String> = new.names.iter().map(head).collect();
        let mut args = vec!["ls-remote", "origin"];
        args.extend(heads.iter().map(String::as_str));
        let there = git(made, &args)?;
        let there: Vec<&str> = there
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .collect();
        let (mut ours, mut taken, mut missing) = (Vec::new(), Vec::new(), Vec::new());
        for (name, head) in new.names.iter().zip(&heads) {
            let state = match there.contains(&head.as_str()) {
                false => &mut missing,
                true if is_ours(name)? => &mut ours,
                true => &mut taken,
            };
            state.push(name.clone());
        }
        Ok::<_, String>((ours, taken, missing))
    };
    let (its, failed) = match new.from {
        None => (
            "the team's branches",
            "so its orchestrator was not started. Close the team and start it again: it gets new \
             branches",
        ),
        Some(_) => ("its branch", "so it was not started"),
    };
    let mut ended = format!("{its} could not be created in the repository, {failed}");
    match found() {
        Ok((ours, taken, missing)) => {
            let first = new.names.first();
            let started = taken.is_empty() && first.is_some_and(|first| ours.contains(first));
            // One that a started run no longer has was merged and deleted.
            let not_ours = if started { Vec::new() } else { missing };
            say(Said::Branches(BranchReport {
                created: ours,
                not_ours: [taken.clone(), not_ours].concat(),
                ..BranchReport::default()
            }));
            if started {
                return Ok(());
            }
            if !taken.is_empty() {
                ended = format!(
                    "the repository already has {}, which this run did not create, {failed}",
                    taken.join(", ")
                );
            }
        }
        Err(_) if pushed => {
            ended = format!(
                "the deck could not confirm whether {its} were created in the repository, where \
                 they may be now, {failed}"
            );
        }
        Err(_) => {}
    }
    let said: String = crate::untrusted_text::visible(&guarded(&why))
        .chars()
        .take(MAX_SAID)
        .collect();
    Err(format!("{ended}. git said: \"{said}\""))
}

/// Run git in `dir`: what it printed, or why it failed. It asks nobody for
/// a password, starts no upkeep that would outlive it, and follows no
/// redirect, so what is cloned is the repository the person named.
pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_with(dir, &[], args)
}

/// [`git`], with `config` (`-c <name>=<value>`, …) for this command alone.
pub(super) fn git_with(dir: &Path, config: &[&str], args: &[&str]) -> Result<String, String> {
    let said = git_bytes(dir, config, args)?;
    Ok(String::from_utf8_lossy(&said).trim().to_string())
}

/// [`git_with`], answering what git wrote as it stands.
pub(super) fn git_bytes(dir: &Path, config: &[&str], args: &[&str]) -> Result<Vec<u8>, String> {
    let out = crate::git_env::git_at(dir)
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(["-c", "http.followRedirects=false"])
        .args(config)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git on the agent's host: {e}"))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let why = String::from_utf8_lossy(&out.stderr);
    // One line: it ends in a pane's last line.
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    let hint = if why.contains("could not read Username") || why.contains("Authentication failed") {
        " (the deck sends a git token only to the hosts its credentials list was installed with)"
    } else if why.contains("requested URL returned error: 30") {
        " (the repository has moved: start the agent with its new address)"
    } else {
        ""
    };
    Err(format!("git {}: {why}{hint}", args[0]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_env::fixture_git;
    use spec::spec;

    fn git(dir: &Path, root: &Path, args: &[&str]) -> String {
        let out = fixture_git(dir, root).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn commit(dir: &Path, root: &Path, file: &str) -> String {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, file).unwrap();
        git(dir, root, &["add", "-A"]);
        git(dir, root, &["commit", "-q", "-m", file]);
        git(dir, root, &["rev-parse", "HEAD"])
    }

    /// The folder for clones, and a repository holding `main` and, with one
    /// commit more, `feature/x`; the commit of each.
    struct Fixture {
        _scratch: tempfile::TempDir,
        root: PathBuf,
        work: PathBuf,
        main: String,
        feature: String,
        /// What the last [`Self::clone`] told the deck of its branches.
        told: std::sync::Mutex<Vec<BranchReport>>,
    }

    impl Fixture {
        fn new() -> Self {
            let scratch = crate::test_temp::tempdir().unwrap();
            let root = scratch.path().canonicalize().unwrap();
            let remote = root.join("remote");
            let work = root.join("work");
            std::fs::create_dir(&remote).unwrap();
            std::fs::create_dir(&work).unwrap();
            git(&remote, &root, &["init", "-q", "-b", "main"]);
            let main = commit(&remote, &root, "main.txt");
            git(&remote, &root, &["checkout", "-q", "-b", "feature/x"]);
            let feature = commit(&remote, &root, "packages/app/app.txt");
            git(&remote, &root, &["checkout", "-q", "main"]);
            Self {
                _scratch: scratch,
                root,
                work,
                main,
                feature,
                told: Default::default(),
            }
        }

        /// A path stands for the URL: the gateway is not in this test.
        fn checkout(&self, branch: Option<&str>, subdir: Option<&str>) -> Checkout {
            Checkout {
                name: "widgets".into(),
                url: self.root.join("remote").to_str().unwrap().into(),
                branch: branch.map(Into::into),
                subdir: subdir.map(Into::into),
                commit: None,
                new_branches: None,
            }
        }

        fn clone(&self, checkout: &Checkout) -> Result<Vec<String>, String> {
            let mut said = Vec::new();
            let mut told = Vec::new();
            let made = check_out(&self.work, checkout, &mut |one| match one {
                Said::Line(line) => said.push(line),
                Said::Branches(report) => told.push(report),
            });
            *self.told.lock().unwrap() = told;
            made.map(|()| said)
        }

        fn holds(&self) -> Vec<std::ffi::OsString> {
            std::fs::read_dir(&self.work)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect()
        }
    }

    /// Scenario: A host clones a repository with no branch named, then one with a branch. Each clone is on the branch asked for, follows the remote's, has an identity to commit with, and nothing half-made is left beside it. Cloning again leaves the agent's own changes alone.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_the_host_clones_the_branch_asked_for() {
        for (branch, name) in [(None, "main"), (Some("feature/x"), "feature/x")] {
            let f = Fixture::new();
            let commit = if branch.is_some() {
                &f.feature
            } else {
                &f.main
            };
            let checkout = f.checkout(branch, branch.map(|_| "packages/app"));
            let said = f.clone(&checkout).expect("cloned");
            assert!(
                said[0].contains("cloning") && said[1].contains(name),
                "{said:?}"
            );
            let at = f.work.join("widgets");
            let git = |args: &[&str]| git(&at, &f.root, args);
            assert_eq!(&git(&["rev-parse", "HEAD"]), commit);
            assert_eq!(git(&["branch", "--show-current"]), name);
            assert_eq!(
                git(&["rev-parse", "--abbrev-ref", "@{upstream}"]),
                format!("origin/{name}")
            );
            assert!(!git(&["config", "--local", "user.email"]).is_empty());
            assert_eq!(f.holds(), ["widgets"]);

            std::fs::write(at.join("main.txt"), "the agent's").unwrap();
            f.clone(&checkout).expect("kept");
            assert_eq!(
                std::fs::read_to_string(at.join("main.txt")).unwrap(),
                "the agent's"
            );
        }
    }

    /// Scenario: A team's role starts after its branch got another commit, then after the branch was moved off the approved one: each time the clone is on the branch, at the approved commit. A commit the repository does not have fails the clone, saying to start again.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_clone_is_at_the_commit_that_was_approved() {
        let f = Fixture::new();
        let remote = f.root.join("remote");
        let mut checkout = f.checkout(Some("feature/x"), None);
        checkout.commit = Some(f.feature.clone());
        let cloned_at_it = || {
            f.clone(&checkout).expect("cloned");
            let at = f.work.join("widgets");
            assert_eq!(git(&at, &f.root, &["rev-parse", "HEAD"]), f.feature);
            assert_eq!(
                git(&at, &f.root, &["branch", "--show-current"]),
                "feature/x"
            );
            std::fs::remove_dir_all(at).unwrap();
        };
        git(&remote, &f.root, &["checkout", "-q", "feature/x"]);
        commit(&remote, &f.root, "later.txt");
        cloned_at_it();
        git(&remote, &f.root, &["reset", "-q", "--hard", &f.main]);
        git(
            &remote,
            &f.root,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        cloned_at_it();

        checkout.commit = Some("a".repeat(40));
        let why = f.clone(&checkout).unwrap_err();
        assert!(why.contains("start it again"), "{why}");
        assert!(f.holds().is_empty());
    }

    fn claim(f: &Fixture, run: &str, names: &[&str], from: Option<&str>) -> Checkout {
        Checkout {
            commit: from.is_none().then(|| f.main.clone()),
            new_branches: Some(NewBranches {
                run: run.into(),
                names: names.iter().map(|name| name.to_string()).collect(),
                from: from.map(Into::into),
            }),
            ..f.checkout(None, None)
        }
    }

    impl Fixture {
        /// The repository's branches but for the two it began with, each with
        /// its commit.
        fn branches(&self) -> Vec<(String, String)> {
            let format = "--format=%(refname:short) %(objectname)";
            let at = self.root.join("remote");
            let all = git(&at, &self.root, &["for-each-ref", format, "refs/heads"]);
            let all = all.lines().filter_map(|line| line.split_once(' '));
            all.filter(|(name, _)| !["main", "feature/x"].contains(name))
                .map(|(name, commit)| (name.to_string(), commit.to_string()))
                .collect()
        }
    }

    /// Scenario: The host of a team's orchestrator creates the run's branches: each starts with a commit of its own, on the approved one, and its clone stays at the approved commit. The host is lost and another takes its place: it finds them to be its own and moves neither. A worker that joins later, after the orchestrator pushed work, gets a branch that starts with that work, asked for twice as well.
    #[spec("substrate/branches/002")]
    #[test]
    fn branches_002_a_runs_branches_are_created_once() {
        let f = Fixture::new();
        let (remote, at) = (f.root.join("remote"), f.work.join("widgets"));
        let team = claim(&f, "run-1", &["deck/1/base", "deck/1/coder"], None);
        f.clone(&team).expect("created");
        let made = f.branches();
        assert_eq!(made.len(), 2);
        let of = |rev: &str| git(&remote, &f.root, &["rev-parse", rev]);
        assert_eq!(of("deck/1/base^"), f.main);
        assert_eq!(of("deck/1/coder^"), of("deck/1/base"));
        assert_eq!(of("deck/1/coder^{tree}"), of("main^{tree}"));
        assert_eq!(git(&at, &f.root, &["rev-parse", "HEAD"]), f.main);
        assert_eq!(git(&at, &f.root, &["branch", "--show-current"]), "main");

        std::fs::remove_dir_all(&at).unwrap();
        f.clone(&team).expect("its own");
        assert_eq!(f.branches(), made);

        git(&at, &f.root, &["switch", "-q", "deck/1/base"]);
        let work = commit(&at, &f.root, "plan.txt");
        git(&at, &f.root, &["push", "-q", "origin", "deck/1/base"]);
        for _ in 0..2 {
            std::fs::remove_dir_all(&at).unwrap();
            f.clone(&claim(&f, "run-1", &["deck/1/late"], Some("deck/1/base")))
                .expect("joined");
            assert_eq!(of("deck/1/late^"), work);
        }
    }

    /// Scenario: One of the names a run wants is taken, then a branch stands where they need a folder, then the repository takes no push. Each time none of the run's branches is there afterwards, nothing is left of the clone, and the reason says to close the team and start it again, and what git said: whole, or cut when it is long, with the control characters written out and a token hidden.
    #[spec("substrate/branches/002")]
    #[test]
    fn branches_002_a_refused_claim_creates_none_and_says_what_git_said() {
        let f = Fixture::new();
        let remote = f.root.join("remote");
        let names = ["deck/1/base", "deck/1/coder"];
        let refused = |said: &str| {
            let before = f.branches();
            let why = f.clone(&claim(&f, "run-1", &names, None)).unwrap_err();
            assert_eq!(f.branches(), before);
            assert!(f.holds().is_empty(), "{:?}", f.holds());
            assert!(why.contains("Close the team and start it again"), "{why}");
            assert!(why.contains(said), "{why}");
            why
        };
        git(&remote, &f.root, &["branch", "deck/1/coder"]);
        refused("deck/1/coder");
        git(&remote, &f.root, &["branch", "-D", "deck/1/coder"]);
        git(&remote, &f.root, &["branch", "deck"]);
        refused("deck");
        git(&remote, &f.root, &["branch", "-D", "deck"]);

        let hook = remote.join(".git/hooks/pre-receive");
        let token = format!("ghp_{}", "D".repeat(40));
        let long = "x".repeat(3 * MAX_SAID);
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        crate::test_isolation::write_script(
            &hook,
            format!("#!/bin/sh\nprintf 'NO\\033[31mPUSH {token} {long}\\n' >&2\nexit 1\n"),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let why = refused("PUSH");
        assert!(!why.contains("DDDD") && why.contains(HIDDEN), "{why}");
        assert!(!why.contains('\u{1b}'), "{why}");
        assert!(why.chars().count() < 2 * MAX_SAID, "{why}");
    }

    /// Scenario: The orchestrator's host is replaced while its run works. A worker's branch that was merged and deleted stops nothing and stays deleted; one that somebody deleted and made again, from the approved commit or from the run's own base branch, is refused by its name and left as it is.
    #[spec("substrate/branches/002")]
    #[test]
    fn branches_002_a_replaced_host_takes_only_the_branches_of_its_run() {
        let f = Fixture::new();
        let (remote, at) = (f.root.join("remote"), f.work.join("widgets"));
        let names = ["deck/1/base", "deck/1/coder", "deck/1/tester"];
        let team = claim(&f, "run-1", &names, None);
        let on_remote = |args: &[&str]| git(&remote, &f.root, args);
        f.clone(&team).expect("created");
        git(&at, &f.root, &["fetch", "-q", "origin"]);
        git(&at, &f.root, &["switch", "-q", "deck/1/base"]);
        commit(&at, &f.root, "merged.txt");
        git(&at, &f.root, &["push", "-q", "origin", "deck/1/base"]);
        for from in ["main", "deck/1/base"] {
            on_remote(&["branch", "-f", "deck/1/coder", from]);
            let before = f.branches();
            std::fs::remove_dir_all(&at).unwrap();
            let why = f.clone(&team).unwrap_err();
            assert!(
                why.contains("already has deck/1/coder, which this run did not create"),
                "{why}"
            );
            assert_eq!(f.branches(), before);
            let told = f.told.lock().unwrap();
            let last = told.last().unwrap();
            assert_eq!(last.created, ["deck/1/base", "deck/1/tester"]);
            assert_eq!(last.not_ours, ["deck/1/coder"]);
            // The next round's host has a clone to lose.
            std::fs::create_dir(&at).unwrap();
        }
        on_remote(&["branch", "-D", "deck/1/coder"]);
        std::fs::remove_dir_all(&at).unwrap();
        f.clone(&team).expect("its own");
        assert_eq!(f.branches().len(), 2);
        let last = f.told.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last.created, ["deck/1/base", "deck/1/tester"]);
        assert!(last.not_ours.is_empty());
    }

    /// Scenario: The repository takes the push that creates a run's branches, and the connection is lost before it says so; nothing can be asked of it afterwards. The start fails saying that the deck could not confirm whether the branches were created, and not that they could not be. The same for a worker that joins.
    #[spec("substrate/branches/002")]
    #[test]
    fn branches_002_a_push_nobody_can_confirm_is_said_to_be_unconfirmed() {
        let f = Fixture::new();
        let (remote, gone) = (f.root.join("remote"), f.root.join("gone"));
        f.clone(&claim(&f, "run-1", &["deck/1/base"], None))
            .expect("created");
        let hook = remote.join(".git/hooks/post-receive");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let script = format!(
            "#!/bin/sh\nmv '{}' '{}'\nkill -9 $PPID\n",
            remote.display(),
            gone.display()
        );
        crate::test_isolation::write_script(&hook, script).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        for (names, from) in [
            (&["deck/2/base", "deck/2/coder"][..], None),
            (&["deck/1/late"], Some("deck/1/base")),
        ] {
            let _ = std::fs::remove_dir_all(f.work.join("widgets"));
            let why = f.clone(&claim(&f, "run-2", names, from)).unwrap_err();
            assert!(why.contains("could not confirm whether"), "{why}");
            assert!(!why.contains("could not be created"), "{why}");
            let unsure = BranchReport {
                unsure: names.iter().map(|name| name.to_string()).collect(),
                ..BranchReport::default()
            };
            assert_eq!(*f.told.lock().unwrap(), [unsure]);
            std::fs::rename(&gone, &remote).unwrap();
            let made = f.branches();
            assert!(made.iter().any(|(name, _)| name == names[0]), "{made:?}");
        }
    }

    /// Scenario: Two runs ask for the same names at the same moment, again and again. One gets them all and the other none, and every branch is the winner's.
    #[spec("substrate/branches/002")]
    #[test]
    fn branches_002_of_two_claims_at_once_one_gets_all() {
        for round in 0..5 {
            let f = Fixture::new();
            let names = ["deck/1/base", "deck/1/coder", "deck/1/tester"];
            let line = std::sync::Barrier::new(2);
            let won = std::thread::scope(|scope| {
                let runs = ["run-a", "run-b"].map(|run| {
                    let (f, line) = (&f, &line);
                    scope.spawn(move || {
                        let work = f.root.join(run);
                        std::fs::create_dir(&work).unwrap();
                        let asked = claim(f, run, &names, None);
                        line.wait();
                        check_out(&work, &asked, &mut |_| {}).is_ok()
                    })
                });
                runs.map(|run| run.join().unwrap())
            });
            assert_ne!(won[0], won[1], "round {round}");
            let made = f.branches();
            assert_eq!(made.len(), 3, "{made:?}");
            let winner = if won[0] { "run-a" } else { "run-b" };
            for name in names {
                let log = ["log", "-1", "--format=%s", name];
                let said = git(&f.root.join("remote"), &f.root, &log);
                assert_eq!(said, start_of(winner, name));
            }
        }
    }

    /// Scenario: The repository is not there, then the branch is not, then the subdirectory. Each time the clone fails naming what is missing, and leaves nothing in the work folder.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_clone_that_fails_says_why_and_leaves_nothing() {
        let f = Fixture::new();
        let mut gone = f.checkout(None, None);
        gone.url = f.root.join("gone").to_str().unwrap().into();
        for (checkout, why) in [
            (gone, "gone"),
            (f.checkout(Some("no-such-branch"), None), "no-such-branch"),
            (f.checkout(None, Some("packages/app")), "packages/app"),
        ] {
            let refused = f.clone(&checkout).unwrap_err();
            assert!(refused.contains(why), "{refused}");
            assert!(f.holds().is_empty(), "{:?}", f.holds());
        }
    }

    /// Scenario: A host is handed a branch, then a subdirectory, then a repository path that is a GitHub token, as a deck that skipped its own check would send them. The clone fails, and neither what it said nor why it failed, git's words included, carries the token.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_the_host_prints_no_token_it_was_given() {
        let f = Fixture::new();
        let token = format!("ghp_{}", "B".repeat(40));
        let mut in_url = f.checkout(None, None);
        in_url.url = f.root.join(&token).to_str().unwrap().into();
        for checkout in [
            f.checkout(Some(&token), None),
            f.checkout(None, Some(&format!("packages/{token}"))),
            in_url,
        ] {
            let mut said = Vec::new();
            let refused =
                check_out(&f.work, &checkout, &mut |l| said.push(format!("{l:?}"))).unwrap_err();
            for text in said.iter().chain([&refused]) {
                assert!(!text.contains("ghp_"), "{text}");
            }
            assert!(refused.contains(HIDDEN), "{refused}");
        }
        assert_eq!(
            guarded("fatal: 'https://github.com/acme/ghp_tools' and feature/x"),
            "fatal: 'https://github.com/acme/ghp_tools' and feature/x"
        );
    }

    /// Scenario: What the host prints about a clone, and git's own error, hide a token followed by `.git`, a slash or `.git/`, or written with percent-escapes, as they hide a bare one.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_the_host_hides_a_token_with_a_suffix_or_an_escape() {
        let token = format!("ghp_{}", "C".repeat(40));
        for line in [
            format!("cloning https://github.com/acme/{token}.git"),
            format!("fatal: repository 'https://github.com/acme/{token}.git/' not found"),
            format!("fatal: Remote branch feature/{token}/ not found"),
            format!(
                "cloning https://github.com/acme/ghp%5F{}.git",
                "C".repeat(40)
            ),
        ] {
            let shown = guarded(&line);
            assert!(!shown.contains(&"C".repeat(40)), "{shown}");
            assert!(shown.contains(HIDDEN), "{shown}");
        }
    }

    /// Scenario: git repeats an address that holds a user name, or a user name and a password, plainly, in quotes or with percent-escapes. What the host prints and why it failed hide them and keep the rest of the address; a long error is cut only after that.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_the_host_hides_who_an_address_signs_in_as() {
        for (user, line) in [
            ("alice", "cloning https://alice@github.com/acme/widgets"),
            (
                "s3cret",
                "fatal: unable to access 'https://alice:s3cret@github.com/acme/widgets/': 401",
            ),
            (
                "s3cret",
                "fatal: https://alice:s3cret(1)@github.com/acme/widgets",
            ),
            (
                "s3cret",
                "fatal: https://al'ice:\"s3cret@github.com/acme/widgets",
            ),
            (
                "s3cret",
                "fatal: https%3A%2F%2Falice%3As3cret%40github.com/acme/widgets",
            ),
            (
                "s3cret",
                "fatal: https://alice:p@s3cret@github.com/acme/widgets",
            ),
        ] {
            let shown = guarded(line);
            assert!(!shown.contains(user) && !shown.contains("alice"), "{shown}");
            assert!(shown.contains(HIDDEN), "{shown}");
            assert!(shown.contains("github.com/acme/widgets"), "{shown}");
        }
        for plain in [
            "https://github.com/acme/widgets: mail dev@example.com",
            "https://github.com/acme/widgets/tree/a@b",
            "git@github.com:acme/widgets",
        ] {
            assert_eq!(guarded(plain), plain);
        }
    }

    /// Scenario: A repository with no commit yet is cloned all the same, for an agent that makes its first one.
    #[test]
    fn an_empty_repository_is_cloned() {
        let f = Fixture::new();
        let empty = f.root.join("empty");
        std::fs::create_dir(&empty).unwrap();
        git(&empty, &f.root, &["init", "-q", "-b", "main"]);
        let mut checkout = f.checkout(None, None);
        checkout.url = empty.to_str().unwrap().into();
        assert_eq!(f.clone(&checkout).expect("cloned").len(), 1);
        assert_eq!(f.holds(), ["widgets"]);
    }

    /// Scenario: A git host answers that the repository moved. The clone does not follow it, and says to give the new address.
    #[spec("substrate/work/001")]
    #[test]
    fn work_001_a_redirect_is_not_followed() {
        use std::io::{Read as _, Write as _};
        let f = Fixture::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let asked = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let n = conn.read(&mut request).unwrap();
            conn.write_all(
                b"HTTP/1.1 301 Moved\r\nLocation: http://127.0.0.1:1/new.git/info/refs\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
            String::from_utf8_lossy(&request[..n]).into_owned()
        });
        let mut checkout = f.checkout(None, None);
        checkout.url = format!("http://{address}/old.git");
        let refused = f.clone(&checkout).unwrap_err();
        assert!(asked.join().unwrap().contains("/old.git/info/refs"));
        assert!(refused.contains("its new address"), "{refused}");
        assert!(f.holds().is_empty());
    }
}

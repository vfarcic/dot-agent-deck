//! `.claude/skills/tag-release/cleanup.sh`, the detector behind the
//! tag-release skill's cleanup step and behind any "clean up the box" request.
//!
//! The script deletes nothing, but the skill deletes what it lists, finished
//! work without asking, so which list a directory lands in IS the safety property:
//! a directory a live process is working in must never be offered, a stray's
//! unpushed commits must be named, and a worktree whose branch is still open
//! must not appear at all. Every one of those is a runtime decision in a shell
//! script, which no compile step sees — the argument `docs/develop/e2e-lanes.md`
//! ("`--workspace` on all three aliases, and the fast-tier exceptions")
//! records for `clean_tmp.rs`, and `reap_orphans.rs` makes for itself.
//!
//! So these tests build a throwaway repository with sibling worktrees, tool
//! caches and stray directories in a `tempfile::tempdir()`, park short-lived
//! processes in some of them, and run the real script against it. `gh` is a
//! stub on `PATH` serving fixed PR lists, so nothing reaches the network, and
//! no test sleeps: a parked process is a `cat` blocked on a pipe the test holds,
//! killed when its guard drops.
//!
//! This module shells out to `git`, which CLAUDE.md rule 5 asks a fast-tier xtask test to
//! justify. The reason is the one `repo_state.rs`'s `mod real_git` gives: the
//! script under test is a collector whose whole job is reading worktrees,
//! branches and remote refs, so hand-written fixtures would test nothing. Every
//! fixture command AND the script itself run with the ambient git environment
//! switched off — configuration, and the location variables that outrank a
//! working directory, with `GIT_CEILING_DIRECTORIES` bounding discovery at the
//! sandbox — so neither can read or write the checkout these tests run in.
//!
//! Tests only. The rules live in the script; this is its gate.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use tempfile::TempDir;

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask/linkage-check sits two levels below the workspace root")
        .join(".claude/skills/tag-release/cleanup.sh")
}

fn tool_present(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Git's location-discovery variables, cleared for every command here. A copy
/// of `repo_state.rs`'s list, which is private to a test module of its own.
const AMBIENT_LOCATION_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

const GH_STUB: &str = r#"#!/usr/bin/env bash
# Offline `gh`: answers the two `gh pr list` calls cleanup.sh makes with the
# lines their `--jq` filters would have produced. A `gh-fail` fixture makes
# every call fail, as an unauthenticated or offline `gh` does.
[ -e "$CLEANUP_TEST_FIXTURES/gh-fail" ] && exit 1
case " $* " in
  *" --state merged "*) cat "$CLEANUP_TEST_FIXTURES/merged.tsv" ;;
  *" --state open "*) cat "$CLEANUP_TEST_FIXTURES/open.txt" ;;
esac
exit 0
"#;

/// Stands in for the deck CLI. `roles --json` answers from the `roles.json`
/// fixture (failing when there is none, as a deck that cannot be reached does);
/// anything else is a deck daemon, `bash <root>/bin/dot-agent-deck daemon
/// serve`, blocked on stdin.
const FAKE_DAEMON: &str = "#!/usr/bin/env bash\n\
if [ \"$1\" = roles ]; then exec cat \"$CLEANUP_TEST_FIXTURES/roles.json\"; fi\n\
read -r _\n";

struct Sandbox {
    _dir: TempDir,
    /// Canonical, because the script and `/proc` both report resolved paths.
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Sandbox {
        let dir = TempDir::new().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonicalize tempdir");
        for d in ["home", "empty-template", "bin", "fixtures", "work"] {
            fs::create_dir_all(root.join(d)).expect("mkdir");
        }
        let gh = root.join("bin/gh");
        fs::write(&gh, GH_STUB).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let daemon = root.join("bin/dot-agent-deck");
        fs::write(&daemon, FAKE_DAEMON).unwrap();
        fs::set_permissions(&daemon, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(root.join("fixtures/merged.tsv"), "").unwrap();
        fs::write(root.join("fixtures/open.txt"), "").unwrap();
        fs::write(root.join("fixtures/roles.json"), "[]\n").unwrap();
        let sb = Sandbox { _dir: dir, root };
        // The script reads `~/Downloads` everywhere but on macOS, so every run
        // reports one platform whatever host runs the tests: Linux, unless a
        // test asks for another.
        sb.set_os("Linux");
        sb
    }

    /// Makes `uname -s` answer `os` for the script; any other `uname` call
    /// goes to the real one.
    fn set_os(&self, os: &str) {
        let stub = self.at("bin/uname");
        fs::write(
            &stub,
            format!(
                "#!/usr/bin/env bash\n\
                 [ \"$1\" = -s ] && [ $# -eq 1 ] && {{ echo {os}; exit 0; }}\n\
                 PATH=\"${{PATH#*:}}\" exec uname \"$@\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// The neutralised environment shared by fixture commands and the script.
    fn env(&self, cmd: &mut Command) {
        let path = format!(
            "{}:{}",
            self.at("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        cmd.env("PATH", path)
            .env("HOME", self.at("home"))
            .env("XDG_CONFIG_HOME", self.at("home/.config"))
            .env("GIT_CONFIG_GLOBAL", self.at("no-such-gitconfig"))
            .env("GIT_CONFIG_SYSTEM", self.at("no-such-gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TEMPLATE_DIR", self.at("empty-template"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "linkage-check tests")
            .env("GIT_AUTHOR_EMAIL", "tests@example.invalid")
            .env("GIT_COMMITTER_NAME", "linkage-check tests")
            .env("GIT_COMMITTER_EMAIL", "tests@example.invalid")
            .env("CLEANUP_TEST_FIXTURES", self.at("fixtures"))
            .env_remove("GIT_DEFAULT_HASH")
            .env_remove("GIT_DEFAULT_REF_FORMAT")
            .env_remove("CLEANUP_PROC_ROOT")
            // The parent, not the root: git never excludes its own cwd, so
            // only the parent bounds a walk that starts at the root.
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.root.parent().unwrap_or(&self.root),
            );
        for var in AMBIENT_LOCATION_VARS {
            cmd.env_remove(var);
        }
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.args(args).current_dir(cwd);
        self.env(&mut cmd);
        let out = cmd
            .output()
            .unwrap_or_else(|e| panic!("failed to invoke `git {}`: {e}", args.join(" ")));
        assert!(
            out.status.success(),
            "fixture command `git {}` failed in {}: {}",
            args.join(" "),
            cwd.display(),
            String::from_utf8_lossy(&out.stderr).trim(),
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Builds the layout every test reads. Returns the main checkout.
    ///
    /// `work/` holds the main checkout `repo`, on a merged branch `parked`, and
    /// everything beside it:
    ///
    /// | sibling            | what it is                                    |
    /// | ------------------ | --------------------------------------------- |
    /// | `repo-done`        | worktree, branch an ancestor of `origin/main` |
    /// | `repo-squashed`    | worktree, tip = a merged PR's head            |
    /// | `repo-open`        | worktree, merged tip but an OPEN PR           |
    /// | `repo-active`      | worktree, unpushed work, no PR                |
    /// | `repo-busy`        | worktree, merged — a process may park here    |
    /// | `repo-pr-7-base`   | detached worktree (`/verify-pr`'s base)       |
    /// | `repo-land`        | detached worktree (`/land-prs`)               |
    /// | `repo-xver-target` | plain directory (`cargo xver`'s target)       |
    /// | `repo-scratch`     | plain directory, purpose unknown              |
    /// | `dad-3-target`     | plain directory, purpose unknown              |
    /// | `repo-clone`       | standalone clone with an unpushed commit      |
    /// | `repo-tagged`      | clone, an unpushed commit only a tag reaches, |
    /// |                    | and a local-only tag on a pushed commit       |
    /// | `repo-deep`        | plain directory, a dirty checkout 7 levels in |
    /// | `repo-many`        | plain directory, 21 nested checkouts          |
    /// | `repo-unborn`      | `git init`, no commit, one staged file        |
    /// | `repo-nest`        | plain directory, an unpushed clone inside it  |
    /// | `repo-held`        | plain directory — a process may park here     |
    /// | `repo-daemon`      | plain directory — a fake daemon may park here |
    /// | `other-project`    | unrelated, must never be listed               |
    fn build(&self) -> PathBuf {
        let seed = self.at("seed");
        fs::create_dir_all(&seed).unwrap();
        self.git(&seed, &["init", "-q"]);
        self.git(&seed, &["checkout", "-q", "-b", "main"]);
        self.git(&seed, &["commit", "-q", "--allow-empty", "-m", "first"]);
        for b in ["done", "open-pr", "busy"] {
            self.git(&seed, &["branch", b]);
        }
        self.git(&seed, &["commit", "-q", "--allow-empty", "-m", "second"]);
        let remote = self.at("remote.git");
        self.git(
            &self.root,
            &["clone", "-q", "--bare", "seed", remote.to_str().unwrap()],
        );

        let work = self.at("work");
        let repo = work.join("repo");
        self.git(&work, &["clone", "-q", remote.to_str().unwrap(), "repo"]);
        for (dir, branch) in [
            ("repo-done", "done"),
            ("repo-open", "open-pr"),
            ("repo-busy", "busy"),
        ] {
            self.git(
                &repo,
                &["worktree", "add", "-q", &format!("../{dir}"), branch],
            );
        }
        for (dir, branch, subject) in [
            ("repo-squashed", "squashed", "squash me"),
            ("repo-active", "active", "work in progress"),
        ] {
            self.git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    branch,
                    &format!("../{dir}"),
                    "origin/main",
                ],
            );
            self.git(
                &work.join(dir),
                &["commit", "-q", "--allow-empty", "-m", subject],
            );
        }
        for dir in ["repo-pr-7-base", "repo-land"] {
            self.git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "--detach",
                    &format!("../{dir}"),
                    "origin/main",
                ],
            );
        }
        let squashed_tip = self.git(&work.join("repo-squashed"), &["rev-parse", "HEAD"]);
        fs::write(
            self.at("fixtures/merged.tsv"),
            format!("squashed\t{squashed_tip}\t5\n"),
        )
        .unwrap();
        fs::write(self.at("fixtures/open.txt"), "open-pr\t12\n").unwrap();

        self.git(
            &work,
            &["clone", "-q", remote.to_str().unwrap(), "repo-clone"],
        );
        self.git(
            &work.join("repo-clone"),
            &["commit", "-q", "--allow-empty", "-m", "local only work"],
        );

        // A clone whose only unpushed commit is reachable from a local tag.
        let tagged = work.join("repo-tagged");
        self.git(
            &work,
            &["clone", "-q", remote.to_str().unwrap(), "repo-tagged"],
        );
        self.git(&tagged, &["checkout", "-q", "--detach"]);
        self.git(
            &tagged,
            &["commit", "-q", "--allow-empty", "-m", "tagged only"],
        );
        self.git(&tagged, &["tag", "-a", "-m", "keep", "keep-me"]);
        self.git(&tagged, &["checkout", "-q", "main"]);
        // A local-only tag on a commit that IS pushed: the commit survives the
        // clone's removal, the tag does not.
        self.git(&tagged, &["tag", "pushed-tag", "origin/main"]);

        // A checkout seven levels down, beyond any shallow search.
        let deep = work.join("repo-deep/a/b/c/d/e/f/inner");
        fs::create_dir_all(&deep).unwrap();
        self.git(&deep, &["init", "-q"]);
        fs::write(deep.join("deep.txt"), "deep").unwrap();

        // More nested checkouts than the script examines.
        for i in 0..21 {
            let d = work.join(format!("repo-many/n{i:02}"));
            fs::create_dir_all(&d).unwrap();
            self.git(&d, &["init", "-q"]);
        }

        // A repository with no commit yet still holds work: a staged file.
        let unborn = work.join("repo-unborn");
        fs::create_dir_all(&unborn).unwrap();
        self.git(&unborn, &["init", "-q"]);
        fs::write(unborn.join("notes.txt"), "draft").unwrap();
        self.git(&unborn, &["add", "notes.txt"]);

        // A plain directory with a clone nested inside it, holding a commit
        // that is nowhere else.
        let nest = work.join("repo-nest/sub");
        fs::create_dir_all(&nest).unwrap();
        self.git(&nest, &["clone", "-q", remote.to_str().unwrap(), "clone"]);
        self.git(
            &nest.join("clone"),
            &["commit", "-q", "--allow-empty", "-m", "nested work"],
        );

        // The main checkout parks on a merged FEATURE branch, which is what the
        // default-branch exclusion alone let through as a merged worktree.
        self.git(&repo, &["checkout", "-q", "-b", "parked", "origin/main"]);

        for d in [
            "repo-xver-target",
            "repo-scratch",
            "dad-3-target",
            "repo-held",
            "repo-daemon",
            "other-project",
        ] {
            fs::create_dir_all(work.join(d)).unwrap();
            fs::write(work.join(d).join("file"), "x").unwrap();
        }
        // A neighbouring project is a checkout of its own, which is what makes
        // it recognisable as a project rather than an unrecognised entry.
        self.git(&work.join("other-project"), &["init", "-q"]);
        repo
    }

    fn run_raw(&self, cwd: &Path, args: &[&str], proc_root: Option<&Path>) -> Output {
        self.run_raw_env(cwd, args, proc_root, &[])
    }

    fn run_raw_env(
        &self,
        cwd: &Path,
        args: &[&str],
        proc_root: Option<&Path>,
        envs: &[(&str, &str)],
    ) -> Output {
        let mut cmd = Command::new("bash");
        cmd.arg(script()).args(args).current_dir(cwd);
        self.env(&mut cmd);
        if let Some(p) = proc_root {
            cmd.env("CLEANUP_PROC_ROOT", p);
        }
        cmd.envs(envs.iter().copied());
        cmd.output().expect("run cleanup.sh")
    }

    /// `cleanup.sh --holders <dir>`: its exit code and stdout.
    fn holders(&self, cwd: &Path, dir: &Path, proc_root: Option<&Path>) -> (i32, String) {
        let out = self.run_raw(cwd, &["--holders", dir.to_str().unwrap()], proc_root);
        (
            out.status
                .code()
                .expect("cleanup.sh --holders exited by signal"),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    }

    fn run(&self, repo: &Path, proc_root: Option<&Path>) -> Report {
        self.run_env(repo, proc_root, &[])
    }

    fn run_env(&self, repo: &Path, proc_root: Option<&Path>, envs: &[(&str, &str)]) -> Report {
        let out: Output = self.run_raw_env(repo, &[], proc_root, envs);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            out.status.success(),
            "cleanup.sh failed: {}\nstdout:\n{stdout}",
            String::from_utf8_lossy(&out.stderr)
        );
        Report::parse(&stdout)
    }
}

/// A process parked in a directory: a `cat` (or the fake daemon) blocked on a
/// pipe this guard owns. Dropping the guard kills and reaps it, so a failing
/// assertion leaves nothing running.
struct Parked(Child);

impl Parked {
    fn cat_in(dir: &Path) -> Parked {
        Parked::spawn(Command::new("cat"), dir)
    }

    fn daemon_in(sandbox: &Sandbox, dir: &Path) -> Parked {
        let mut cmd = Command::new(sandbox.at("bin/dot-agent-deck"));
        cmd.args(["daemon", "serve"]);
        Parked::spawn(cmd, dir)
    }

    fn spawn(mut cmd: Command, dir: &Path) -> Parked {
        let child = cmd
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn parked process");
        Parked(child)
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Parked {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Report {
    stdout: String,
    keys: BTreeMap<String, String>,
    lists: BTreeMap<String, Vec<String>>,
}

impl Report {
    fn parse(stdout: &str) -> Report {
        let mut keys = BTreeMap::new();
        let mut lists: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut current: Option<String> = None;
        for line in stdout.lines() {
            if let Some(item) = line.strip_prefix("  ") {
                let list = current.as_ref().expect("an item outside any list");
                lists.get_mut(list).unwrap().push(item.to_string());
            } else if let Some((k, v)) = line.split_once('=') {
                keys.insert(k.to_string(), v.to_string());
                current = None;
            } else if let Some(h) = line.strip_suffix(':') {
                lists.insert(h.to_string(), Vec::new());
                current = Some(h.to_string());
            }
        }
        Report {
            stdout: stdout.to_string(),
            keys,
            lists,
        }
    }

    fn key(&self, k: &str) -> &str {
        self.keys
            .get(k)
            .map(String::as_str)
            .unwrap_or_else(|| panic!("no {k}= in:\n{}", self.stdout))
    }

    fn list(&self, name: &str) -> &[String] {
        self.lists
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_else(|| panic!("no {name}: list in:\n{}", self.stdout))
    }

    /// The entry in `list` that names `path` as its first `|` field.
    fn entry(&self, list: &str, path: &Path) -> Option<&String> {
        let p = path.to_str().unwrap();
        self.list(list)
            .iter()
            .find(|l| l.split('|').next() == Some(p))
    }

    /// Every list whose entries name `path` in their first field.
    fn lists_naming(&self, path: &Path) -> Vec<&str> {
        let p = path.to_str().unwrap();
        self.lists
            .iter()
            .filter(|(_, items)| items.iter().any(|l| l.split('|').next() == Some(p)))
            .map(|(k, _)| k.as_str())
            .collect()
    }

    fn mentions(&self, needle: &str) -> bool {
        self.stdout.contains(needle)
    }
}

/// Scenario: build a repository with merged, squash-merged, open-PR and active
/// worktrees, detached worktrees, tool caches and stray directories beside it,
/// park processes in a merged worktree, a stray directory and a deleted
/// directory, run `cleanup.sh` from a linked worktree, and check each lands in
/// exactly the list the skill acts on — and that no directory with a live
/// process in it is offered.
#[test]
fn every_leftover_lands_in_its_list_and_a_busy_directory_is_never_offered() {
    if !tool_present("bash") || !tool_present("git") {
        eprintln!("SKIP: cleanup.sh's sandbox test needs bash and git on PATH");
        return;
    }
    let sb = Sandbox::new();
    sb.build();
    let work = sb.at("work");
    let w = |d: &str| work.join(d);

    let linux = cfg!(target_os = "linux");
    let _busy = Parked::cat_in(&w("repo-busy"));
    let held = Parked::cat_in(&w("repo-held"));
    let daemon = Parked::daemon_in(&sb, &w("repo-daemon"));
    let gone_dir = w("gone");
    fs::create_dir_all(&gone_dir).unwrap();
    let orphan = Parked::cat_in(&gone_dir);
    fs::remove_dir(&gone_dir).unwrap();

    // From a linked worktree, so the main checkout is not excluded merely as
    // the worktree the script stands in.
    let r = sb.run(&w("repo-active"), None);
    assert_eq!(r.key("NOTHING_TO_CLEAN"), "false", "{}", r.stdout);
    assert_eq!(r.key("SIBLING_ROOT"), work.to_str().unwrap());

    // Merged worktrees, by ancestry and by merged-PR head SHA.
    for d in ["repo-done", "repo-squashed"] {
        assert!(
            r.entry("WORKTREES", &w(d)).is_some(),
            "{d} should be offered as a merged worktree:\n{}",
            r.stdout
        );
    }
    // An open PR's worktree, unpushed work and the main checkout appear nowhere.
    for d in ["repo-open", "repo-active", "repo", "other-project"] {
        assert!(
            r.lists_naming(&w(d)).is_empty(),
            "{d} must not be listed, but is in {:?}:\n{}",
            r.lists_naming(&w(d)),
            r.stdout
        );
    }
    let locals = r.list("LOCAL_BRANCHES");
    assert!(
        locals.iter().any(|l| l.starts_with("done ")),
        "{}",
        r.stdout
    );
    assert!(
        locals.iter().any(|l| l.starts_with("squashed ")),
        "{}",
        r.stdout
    );
    assert!(
        !locals
            .iter()
            .any(|l| l.starts_with("open-pr ") || l.starts_with("active ")),
        "an open-PR or unmerged branch was offered:\n{}",
        r.stdout
    );
    assert!(
        r.list("REMOTE_BRANCHES")
            .iter()
            .any(|l| l.starts_with("done ")),
        "{}",
        r.stdout
    );

    // Detached worktrees: `/verify-pr`'s base is its own kind, `-land` a cache.
    let base = r
        .entry("DETACHED_WORKTREES", &w("repo-pr-7-base"))
        .unwrap_or_else(|| panic!("repo-pr-7-base not detached:\n{}", r.stdout));
    assert!(base.contains("every commit is on a remote"), "{base}");
    let land = r
        .entry("TOOL_CACHES", &w("repo-land"))
        .unwrap_or_else(|| panic!("repo-land not a cache:\n{}", r.stdout));
    assert!(land.contains("|land-worktree|size="), "{land}");
    let xver = r
        .entry("TOOL_CACHES", &w("repo-xver-target"))
        .unwrap_or_else(|| panic!("repo-xver-target not a cache:\n{}", r.stdout));
    assert!(xver.contains("|xver|size="), "{xver}");

    // Strays carry size and modification time; a clone names its unpushed commit.
    for d in ["repo-scratch", "dad-3-target"] {
        let e = r
            .entry("STRAY_DIRS", &w(d))
            .unwrap_or_else(|| panic!("{d} not a stray:\n{}", r.stdout));
        assert!(e.contains("|size=") && e.contains("|modified="), "{e}");
        assert!(e.contains("git: not a checkout"), "{e}");
    }
    let clone = r
        .entry("STRAY_DIRS", &w("repo-clone"))
        .unwrap_or_else(|| panic!("repo-clone not a stray:\n{}", r.stdout));
    assert!(
        clone.contains("UNPUSHED 1 commit(s)") && clone.contains("local only work"),
        "the clone's unpushed commit must be named: {clone}"
    );
    let tagged = r
        .entry("STRAY_DIRS", &w("repo-tagged"))
        .unwrap_or_else(|| panic!("repo-tagged not a stray:\n{}", r.stdout));
    assert!(
        tagged.contains("UNPUSHED 1 commit(s)") && tagged.contains("tagged only"),
        "a commit only a local tag reaches must be named: {tagged}"
    );
    assert!(
        tagged.contains("LOCAL TAGS not in this repository:")
            && tagged.contains("keep-me")
            && tagged.contains("pushed-tag"),
        "local-only tags must be named, even on a pushed commit: {tagged}"
    );
    let deep = r
        .entry("STRAY_DIRS", &w("repo-deep"))
        .unwrap_or_else(|| panic!("repo-deep not a stray:\n{}", r.stdout));
    assert!(
        deep.contains("nested a/b/c/d/e/f/inner: no commits; UNCOMMITTED CHANGES"),
        "a dirty checkout deep inside a stray must be named: {deep}"
    );
    let many = r
        .entry("STRAY_DIRS", &w("repo-many"))
        .unwrap_or_else(|| panic!("repo-many not a stray:\n{}", r.stdout));
    assert!(
        many.contains("COULD NOT VERIFY nested checkouts past the first 20 examined"),
        "a scan that stopped early must say so rather than vouch: {many}"
    );
    let unborn = r
        .entry("STRAY_DIRS", &w("repo-unborn"))
        .unwrap_or_else(|| panic!("repo-unborn not a stray:\n{}", r.stdout));
    assert!(
        unborn.contains("git: no commits; UNCOMMITTED CHANGES"),
        "a repository with no commit but a staged file must say so: {unborn}"
    );
    let nest = r
        .entry("STRAY_DIRS", &w("repo-nest"))
        .unwrap_or_else(|| panic!("repo-nest not a stray:\n{}", r.stdout));
    assert!(
        nest.contains("nested sub/clone:")
            && nest.contains("UNPUSHED 1 commit(s)")
            && nest.contains("nested work"),
        "a clone nested inside a stray must have its unpushed commit named: {nest}"
    );

    if linux {
        assert_eq!(r.key("PROC_CHECK"), "ok");
        // A directory with a live process in it is held, never offered.
        for (d, list) in [
            ("repo-busy", "WORKTREES"),
            ("repo-held", "STRAY_DIRS"),
            ("repo-daemon", "STRAY_DIRS"),
        ] {
            assert!(
                r.entry(list, &w(d)).is_none(),
                "{d} has a live process in it and must not be offered in {list}:\n{}",
                r.stdout
            );
            assert!(
                r.entry("HELD_DIRS", &w(d)).is_some(),
                "{d} should be HELD:\n{}",
                r.stdout
            );
        }
        let pids: Vec<&str> = r
            .list("PROCESSES")
            .iter()
            .filter_map(|l| l.split('|').next())
            .collect();
        assert!(
            pids.contains(&held.pid().to_string().as_str()),
            "{}",
            r.stdout
        );
        assert!(
            pids.contains(&orphan.pid().to_string().as_str()),
            "a process whose cwd was deleted should be listed:\n{}",
            r.stdout
        );
        assert!(
            !pids.contains(&daemon.pid().to_string().as_str()),
            "a dot-agent-deck daemon must never be offered for a kill:\n{}",
            r.stdout
        );
        assert!(r.mentions("never offered for a kill"), "{}", r.stdout);
        // Each process carries its start time, which the kill step compares to
        // tell it from a later process given the same pid.
        let entry = r
            .list("PROCESSES")
            .iter()
            .find(|l| l.starts_with(&format!("{}|", held.pid())))
            .unwrap();
        let start = entry.split('|').nth(1).unwrap();
        assert!(
            start
                .strip_prefix("start=")
                .is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())),
            "expected `start=<ticks>` as the second field: {entry}"
        );

        // `--holders`, the pre-removal re-check: 1 and the holder's pid for a
        // busy directory, 0 for an idle one.
        let (code, out) = sb.holders(&w("repo-active"), &w("repo-held"), None);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains(&format!("  {}|start=", held.pid())), "{out}");
        let (code, out) = sb.holders(&w("repo-active"), &w("repo-scratch"), None);
        assert_eq!(code, 0, "{out}");
        // A process that arrives after the snapshot is still caught.
        let late = Parked::cat_in(&w("repo-scratch"));
        let (code, out) = sb.holders(&w("repo-active"), &w("repo-scratch"), None);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains(&format!("  {}|", late.pid())), "{out}");
    } else {
        assert_eq!(r.key("PROC_CHECK"), "unavailable");
        let e = r.entry("STRAY_DIRS", &w("repo-held")).unwrap();
        assert!(e.contains("processes: could not check"), "{e}");
    }
}

/// Scenario: point the process scan at a directory that is not a `/proc`, run
/// `cleanup.sh`, and check it reports the check as unavailable and labels each
/// directory "could not check" instead of claiming nothing runs there.
#[test]
fn without_proc_every_directory_says_the_process_check_could_not_run() {
    if !tool_present("bash") || !tool_present("git") {
        eprintln!("SKIP: cleanup.sh's sandbox test needs bash and git on PATH");
        return;
    }
    let sb = Sandbox::new();
    let repo = sb.build();
    let work = sb.at("work");
    let r = sb.run(&repo, Some(&sb.at("no-proc-here")));

    assert_eq!(r.key("PROC_CHECK"), "unavailable", "{}", r.stdout);
    for (list, d) in [
        ("STRAY_DIRS", "repo-held"),
        ("STRAY_DIRS", "repo-scratch"),
        ("TOOL_CACHES", "repo-xver-target"),
        ("DETACHED_WORKTREES", "repo-pr-7-base"),
    ] {
        let e = r
            .entry(list, &work.join(d))
            .unwrap_or_else(|| panic!("{d} missing from {list}:\n{}", r.stdout));
        assert!(e.contains("processes: could not check"), "{e}");
        assert!(!e.contains("processes: none"), "{e}");
    }
    assert!(r.list("HELD_DIRS").is_empty(), "{}", r.stdout);
    assert!(r.list("PROCESSES").is_empty(), "{}", r.stdout);

    // The pre-removal re-check refuses to vouch for a directory it could not
    // check: exit 2, not the 0 that means "nothing is there".
    let (code, out) = sb.holders(
        &repo,
        &work.join("repo-scratch"),
        Some(&sb.at("no-proc-here")),
    );
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("PROC_CHECK=unavailable"), "{out}");
}

/// Scenario: build a checkout whose ignored files are build output and the
/// deck's own files, add a note, a lone file named `finished`, a kept report and
/// fresh then week-old test recordings one at a time, and run `cleanup.sh
/// --ignored` and `--recent` after each; the verdict is the exit code, 0 only
/// for regenerable or old content, 1 naming what to keep, 2 when the scan fails.
#[test]
fn ignored_and_recent_checks_give_their_verdict_by_exit_code() {
    if !tool_present("bash") || !tool_present("git") || !tool_present("touch") {
        eprintln!("SKIP: cleanup.sh's check-mode test needs bash, git and touch on PATH");
        return;
    }
    let sb = Sandbox::new();
    let repo = sb.at("work/plain");
    fs::create_dir_all(&repo).unwrap();
    sb.git(&repo, &["init", "-q"]);
    fs::write(
        repo.join(".gitignore"),
        "target/\n.dot-agent-deck/\nnode_modules/\nfinished\nnotes.txt\n",
    )
    .unwrap();
    for d in ["target/debug", "desktop/node_modules/x", ".dot-agent-deck"] {
        fs::create_dir_all(repo.join(d)).unwrap();
    }
    for (f, body) in [
        ("target/debug/out", "x"),
        ("desktop/node_modules/x/i.js", "x"),
        (".dot-agent-deck/.gitignore", "*\n"),
        (".dot-agent-deck/dispatch-task-w-1.md", "task"),
        (".dot-agent-deck/inbox-message-1.md", "message"),
    ] {
        fs::write(repo.join(f), body).unwrap();
    }
    // As in this repository, tracked files sit under `desktop/` and
    // `.dot-agent-deck/`, so git lists their ignored content entry by entry
    // rather than collapsing each into one untracked directory.
    fs::write(repo.join("desktop/package.json"), "{}").unwrap();
    fs::write(repo.join(".dot-agent-deck/tracked.md"), "tracked").unwrap();
    sb.git(
        &repo,
        &[
            "add",
            "-f",
            ".gitignore",
            "desktop/package.json",
            ".dot-agent-deck/tracked.md",
        ],
    );
    sb.git(&repo, &["commit", "-q", "-m", "tracked"]);
    let check = |mode: &str, p: &Path| -> (i32, String) {
        let out = sb.run_raw(&repo, &[mode, p.to_str().unwrap()], None);
        (
            out.status.code().expect("cleanup.sh exited by signal"),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    };
    // Backdate a path well past both windows (24 hours, 7 days).
    let backdate = |p: &Path| {
        let ok = Command::new("touch")
            .args(["-t", "202001010000"])
            .arg(p)
            .status()
            .expect("run touch")
            .success();
        assert!(ok, "touch -t failed on {}", p.display());
    };

    // Only regenerable content: finished.
    let (code, out) = check("--ignored", &repo);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("IGNORED_CHECK=ok"), "{out}");

    // Each kind of real content is named and keeps the worktree, a file whose
    // name is the word a success might print included.
    for f in ["notes.txt", "finished", ".dot-agent-deck/kept-report.md"] {
        fs::write(repo.join(f), "keep me").unwrap();
        let (code, out) = check("--ignored", &repo);
        assert_eq!(code, 1, "{f}: {out}");
        assert!(out.contains(&format!("KEEP: {f}\n")), "{f}: {out}");
        fs::remove_file(repo.join(f)).unwrap();
    }

    // Recordings are kept while fresh and exempt once a week old.
    let rec = repo.join(".dot-agent-deck/recordings");
    let run = rec.join("some_test");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("full-stream.cast"), "cast").unwrap();
    let (code, out) = check("--ignored", &repo);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("KEEP: .dot-agent-deck/recordings/"), "{out}");
    for p in [run.join("full-stream.cast"), run.clone(), rec.clone()] {
        backdate(&p);
    }
    let (code, out) = check("--ignored", &repo);
    assert_eq!(code, 0, "{out}");

    // A directory git cannot read as a checkout is "could not check", not clean.
    let plain = sb.at("not-a-checkout");
    fs::create_dir_all(&plain).unwrap();
    let (code, out) = check("--ignored", &plain);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("IGNORED_CHECK=failed"), "{out}");

    // `--recent`: a fresh tree names what is recent, an old one passes, and a
    // path it cannot scan is "could not check".
    let (code, out) = check("--recent", &repo);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("RECENT: "), "{out}");
    let old = sb.at("old-stray");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("file"), "x").unwrap();
    backdate(&old.join("file"));
    backdate(&old);
    let (code, out) = check("--recent", &old);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("RECENT_CHECK=ok"), "{out}");
    let (code, out) = check("--recent", &sb.at("no-such-path"));
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("RECENT_CHECK=failed"), "{out}");

    // With a mark, "recent" means changed after the mark: a file already
    // there and edited while the question was open counts, an old one not.
    // Edited today but before the question was asked: not recent by the mark.
    fs::write(old.join("file"), "seen").unwrap();
    let mark = sb.at("asked.mark");
    fs::write(&mark, "").unwrap();
    let check_since = |p: &Path, m: &Path| -> (i32, String) {
        let out = sb.run_raw(
            &repo,
            &["--recent", p.to_str().unwrap(), m.to_str().unwrap()],
            None,
        );
        (
            out.status.code().expect("cleanup.sh exited by signal"),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    };
    let (code, out) = check_since(&old, &mark);
    assert_eq!(code, 0, "{out}");
    let back = Command::new("touch")
        .args(["-t", "202001010000"])
        .arg(&mark)
        .status()
        .expect("run touch")
        .success();
    assert!(back, "backdating the mark failed");
    fs::write(old.join("file"), "edited").unwrap();
    backdate(&old);
    let (code, out) = check_since(&old, &mark);
    assert_eq!(code, 1, "{out}");
    assert!(
        // The directory or the file: backdating either changes its ctime.
        out.contains("RECENT: ") && out.contains("old-stray"),
        "{out}"
    );
    // A rewrite after the mark that puts the old modification time back is
    // still seen, by its inode change time. Change times cannot be set, and
    // ordering two of them needs a sleep, which this tier does not take; so
    // the mark is dated between the file's restored mtime (2020) and its
    // ctime (now), and the FILE is checked, asserting the property itself: an
    // mtime before the mark with a ctime after it reads as changed.
    let mark2 = sb.at("asked-again.mark");
    fs::write(&mark2, "").unwrap();
    let dated = Command::new("touch")
        .args(["-t", "202101010000"])
        .arg(&mark2)
        .status()
        .expect("run touch")
        .success();
    assert!(dated, "dating the mark failed");
    fs::write(old.join("file"), "rewritten").unwrap();
    backdate(&old.join("file"));
    backdate(&old);
    let (code, out) = check_since(&old.join("file"), &mark2);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("old-stray/file"), "{out}");
    let (code, out) = check_since(&old, &sb.at("no-such-mark"));
    assert_eq!(code, 2, "{out}");
    assert!(
        out.contains("RECENT_ERROR: mark file") && out.contains("no-such-mark"),
        "{out}"
    );
    // A scan that fails says what it could not read.
    let (code, out) = check("--recent", &sb.at("no-such-path"));
    assert_eq!(code, 2, "{out}");
    assert!(
        out.contains("RECENT_ERROR: ") && out.contains("no-such-path"),
        "{out}"
    );

    // A linked worktree whose files are all old is still recent once a file is
    // staged there: the index lives in the main repository, not below it.
    sb.git(&repo, &["worktree", "add", "-q", "--detach", "../linked"]);
    let linked = sb.at("work/linked");
    let gitdir = repo.join(".git/worktrees/linked");
    let backdate_tree = |p: &Path| {
        let ok = Command::new("find")
            .arg(p)
            .args(["-exec", "touch", "-t", "202001010000", "{}", "+"])
            .status()
            .expect("run find")
            .success();
        assert!(ok, "backdating {} failed", p.display());
    };
    fs::write(linked.join("staged.md"), "work").unwrap();
    backdate_tree(&linked);
    backdate_tree(&gitdir);
    let (code, out) = check("--recent", &linked);
    assert_eq!(code, 0, "{out}");
    sb.git(&linked, &["add", "staged.md"]);
    fs::write(linked.join("staged.md"), "work").unwrap();
    backdate_tree(&linked);
    let (code, out) = check("--recent", &linked);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains(".git/worktrees/linked"), "{out}");

    // The same when that metadata directory is reached through a symlink.
    let moved = sb.at("moved-gitdir");
    fs::rename(&gitdir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &gitdir).unwrap();
    // Its relative `commondir` would now resolve from the new place.
    fs::write(
        moved.join("commondir"),
        format!("{}\n", repo.join(".git").display()),
    )
    .unwrap();
    fs::write(linked.join("second.md"), "work").unwrap();
    backdate_tree(&linked);
    backdate_tree(&moved);
    let (code, out) = check("--recent", &linked);
    assert_eq!(code, 0, "{out}");
    sb.git(&linked, &["add", "second.md"]);
    backdate_tree(&linked);
    let (code, out) = check("--recent", &linked);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("moved-gitdir"), "{out}");
}

/// Scenario: on top of the standard sandbox, start deck "units" in a merged
/// worktree and in a brand-new one level with `main`, leave a worktree at an
/// earlier commit of a merged PR whose branch was deleted, a `/verify-pr`
/// checkout of a merged PR with `main` merged into it, an unmerged worktree, a
/// cargo build dir and unrecognised entries in the sibling root and `$HOME`,
/// run `cleanup.sh`, and check each lands where the skill expects; then make
/// `gh` and the deck unreachable and check nothing is offered as merged.
#[test]
fn units_merged_pr_history_build_dirs_and_unrecognised_entries() {
    if !tool_present("bash") || !tool_present("git") {
        eprintln!("SKIP: cleanup.sh's sandbox test needs bash and git on PATH");
        return;
    }
    let sb = Sandbox::new();
    let repo = sb.build();
    let work = sb.at("work");
    let w = |d: &str| work.join(d);
    let remote = sb.at("remote.git");
    let remote_s = remote.to_str().unwrap();
    let mut merged = fs::read_to_string(sb.at("fixtures/merged.tsv")).unwrap();

    // A second clone outside the sibling root, for pushing what this checkout
    // must not have fetched.
    let aux = sb.at("aux");
    sb.git(&sb.root, &["clone", "-q", remote_s, "aux"]);

    // 1. A merged PR's earlier commit: the branch's remote was deleted after the
    // merge, and the PR's head (one commit later) was never fetched here.
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "early",
            "../repo-early",
            "origin/main",
        ],
    );
    sb.git(
        &w("repo-early"),
        &["commit", "-q", "--allow-empty", "-m", "c1"],
    );
    let c1 = sb.git(&w("repo-early"), &["rev-parse", "HEAD"]);
    sb.git(
        &w("repo-early"),
        &["push", "-q", "origin", "HEAD:refs/heads/early"],
    );
    sb.git(&aux, &["fetch", "-q", "origin", "early"]);
    sb.git(&aux, &["checkout", "-q", "-b", "early", "FETCH_HEAD"]);
    sb.git(&aux, &["commit", "-q", "--allow-empty", "-m", "c2"]);
    let c2 = sb.git(&aux, &["rev-parse", "HEAD"]);
    sb.git(&aux, &["push", "-q", "origin", "HEAD:refs/pull/9/head"]);
    sb.git(&aux, &["push", "-q", "origin", "--delete", "early"]);
    merged.push_str(&format!("early\t{c2}\t9\n"));

    // 2. A merged PR's head plus a local commit the PR never carried: not
    // merged, and with no open PR it is an abandoned worktree.
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "advanced",
            "../repo-advanced",
            "origin/main",
        ],
    );
    sb.git(
        &w("repo-advanced"),
        &["commit", "-q", "--allow-empty", "-m", "pr head"],
    );
    let adv_head = sb.git(&w("repo-advanced"), &["rev-parse", "HEAD"]);
    sb.git(
        &w("repo-advanced"),
        &["commit", "-q", "--allow-empty", "-m", "local extra"],
    );
    fs::write(w("repo-advanced").join("notes.txt"), "draft").unwrap();
    // A wholly untracked directory counts as its files, not as one entry, and
    // a CACHEDIR.TAG without the spec's signature does not make a build dir.
    fs::create_dir_all(w("repo-advanced").join("drafts")).unwrap();
    for f in ["a.md", "b.md", "c.md"] {
        fs::write(w("repo-advanced").join("drafts").join(f), "draft").unwrap();
    }
    // A name git quotes in plain porcelain output is still one directory.
    fs::create_dir_all(w("repo-advanced").join("dr\u{e4}fts")).unwrap();
    for f in ["x.md", "y.md"] {
        fs::write(w("repo-advanced").join("dr\u{e4}fts").join(f), "draft").unwrap();
    }
    fs::create_dir_all(w("repo-advanced").join("fake-cache")).unwrap();
    fs::write(
        w("repo-advanced").join("fake-cache/CACHEDIR.TAG"),
        "not a cache\n",
    )
    .unwrap();
    merged.push_str(&format!("advanced\t{adv_head}\t10\n"));

    // 3. A `/verify-pr` checkout: `pr-11-verify` at the PR's head with `main`
    // (advanced since) merged in, plus a detached worktree at that merge, which
    // also holds a second cargo build dir.
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "pr-11-verify",
            "../repo-verify",
            "origin/main",
        ],
    );
    sb.git(
        &w("repo-verify"),
        &["commit", "-q", "--allow-empty", "-m", "contributor"],
    );
    let p = sb.git(&w("repo-verify"), &["rev-parse", "HEAD"]);
    sb.git(
        &w("repo-verify"),
        &["push", "-q", "origin", "HEAD:refs/pull/11/head"],
    );
    sb.git(&aux, &["checkout", "-q", "main"]);
    sb.git(
        &aux,
        &["commit", "-q", "--allow-empty", "-m", "main moves on"],
    );
    sb.git(&aux, &["push", "-q", "origin", "main"]);
    sb.git(&w("repo-verify"), &["fetch", "-q", "origin"]);
    sb.git(
        &w("repo-verify"),
        &["merge", "-q", "--no-edit", "--no-ff", "origin/main"],
    );
    let m = sb.git(&w("repo-verify"), &["rev-parse", "HEAD"]);
    merged.push_str(&format!("contrib-feature\t{p}\t11\n"));
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            "../repo-verify-base",
            &m,
        ],
    );
    let build = w("repo-verify-base").join("target-audit7");
    fs::create_dir_all(&build).unwrap();
    fs::write(
        build.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();

    // 3b. A merged PR's head with `main` merged in by hand, the merge carrying
    // an edit of its own: that edit exists nowhere else, so it is not merged.
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "evil",
            "../repo-evil",
            "origin/main~1",
        ],
    );
    sb.git(
        &w("repo-evil"),
        &["commit", "-q", "--allow-empty", "-m", "evil work"],
    );
    let evil_head = sb.git(&w("repo-evil"), &["rev-parse", "HEAD"]);
    sb.git(
        &w("repo-evil"),
        &["push", "-q", "origin", "HEAD:refs/pull/13/head"],
    );
    sb.git(
        &w("repo-evil"),
        &["merge", "-q", "--no-ff", "--no-commit", "origin/main"],
    );
    fs::write(w("repo-evil").join("resolution.txt"), "by hand").unwrap();
    sb.git(&w("repo-evil"), &["add", "resolution.txt"]);
    sb.git(&w("repo-evil"), &["commit", "-q", "--no-edit"]);
    merged.push_str(&format!("evil\t{evil_head}\t13\n"));
    fs::write(sb.at("fixtures/merged.tsv"), &merged).unwrap();

    // 3c. A `/verify-pr` review of OPEN PR #12: its `pr-12-verify` checkout,
    // level with `main`, and its detached merge-base checkout.
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "pr-12-verify",
            "../repo-open-verify",
            "origin/main",
        ],
    );
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            "../repo-pr-12-base",
            "origin/main",
        ],
    );
    // `/verify-pr` run from a linked checkout names the baseline after it.
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            "../repo-verify-pr-12-base",
            "origin/main",
        ],
    );

    // 4. Deck units: one in a merged worktree, one in a worktree created a
    // moment ago on a branch level with `main`.
    sb.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fresh",
            "../repo-fresh",
            "origin/main",
        ],
    );
    // A third unit works inside an otherwise unrecognised folder in `$HOME`.
    let home = sb.at("home");
    fs::create_dir_all(home.join("lab/unit")).unwrap();
    let roles = format!(
        "[{{\"name\":\"a\",\"folder\":\"{}\"}},\n {{\"name\":\"b\",\"folder\": \"{}\"}},\n {{\"name\":\"c\",\"folder\": \"{}\"}}]\n",
        w("repo-done").display(),
        w("repo-fresh").display(),
        home.join("lab/unit").display()
    );
    fs::write(sb.at("fixtures/roles.json"), &roles).unwrap();

    // 5. Unrecognised entries, beside recognised ones.
    fs::write(w("code-to-usb.sh"), "#!/bin/sh\n").unwrap();
    for d in ["dev", "Documents", ".hidden", "Downloads"] {
        fs::create_dir_all(home.join(d)).unwrap();
    }
    fs::write(home.join("Downloads/ci.log"), "log").unwrap();
    fs::create_dir_all(home.join("project")).unwrap();
    sb.git(&home.join("project"), &["init", "-q"]);

    let r = sb.run(&w("repo-active"), None);
    assert_eq!(r.key("GH_CHECK"), "ok", "{}", r.stdout);
    assert_eq!(r.key("DECK_CHECK"), "ok", "{}", r.stdout);

    // Units are never offered, nor are their branches.
    for d in ["repo-done", "repo-fresh"] {
        let e = r
            .entry("HELD_DIRS", &w(d))
            .unwrap_or_else(|| panic!("{d} not held:\n{}", r.stdout));
        assert!(e.contains("live deck unit"), "{e}");
        assert_eq!(r.lists_naming(&w(d)), vec!["HELD_DIRS"], "{}", r.stdout);
    }
    for b in ["done", "fresh"] {
        for list in ["LOCAL_BRANCHES", "REMOTE_BRANCHES"] {
            assert!(
                !r.list(list).iter().any(|l| l.split(' ').next() == Some(b)),
                "unit branch {b} offered in {list}:\n{}",
                r.stdout
            );
        }
    }

    // An earlier commit of a merged PR, and a verify-pr checkout of one, are
    // merged; the branch is vetted at its own tip.
    assert!(
        r.list("WORKTREES")
            .iter()
            .any(|l| l == &format!("{}|early", w("repo-early").display())),
        "{}",
        r.stdout
    );
    assert!(
        r.list("LOCAL_BRANCHES").contains(&format!("early {c1}")),
        "{}",
        r.stdout
    );
    assert!(
        r.list("WORKTREES")
            .iter()
            .any(|l| l == &format!("{}|pr-11-verify", w("repo-verify").display())),
        "{}",
        r.stdout
    );

    // A commit the PR never carried keeps it unmerged: abandoned, with what
    // removal would lose counted.
    assert!(
        r.entry("WORKTREES", &w("repo-advanced")).is_none(),
        "{}",
        r.stdout
    );
    let adv = r
        .entry("ABANDONED_WORKTREES", &w("repo-advanced"))
        .unwrap_or_else(|| panic!("repo-advanced not abandoned:\n{}", r.stdout));
    assert!(
        adv.contains("|advanced|size=") && adv.contains("|modified="),
        "{adv}"
    );
    assert!(
        adv.contains("UNCOMMITTED CHANGES: 0 modified or staged, 7 untracked"),
        "{adv}"
    );
    let out = sb.run_raw(
        &w("repo-active"),
        &["--build-dirs", w("repo-advanced").to_str().unwrap()],
        None,
    );
    let out = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(!out.contains("BUILD_DIR:"), "{out}");

    // A merge with an edit of its own keeps its branch unmerged.
    assert!(
        r.entry("WORKTREES", &w("repo-evil")).is_none(),
        "{}",
        r.stdout
    );
    assert!(
        r.entry("ABANDONED_WORKTREES", &w("repo-evil")).is_some(),
        "{}",
        r.stdout
    );
    assert!(
        !r.list("LOCAL_BRANCHES")
            .iter()
            .any(|l| l.starts_with("evil ")),
        "{}",
        r.stdout
    );

    // An open PR's review checkouts are never offered.
    assert!(
        r.lists_naming(&w("repo-open-verify")).is_empty(),
        "{}",
        r.stdout
    );
    let b12 = r
        .entry("HELD_DIRS", &w("repo-pr-12-base"))
        .unwrap_or_else(|| panic!("repo-pr-12-base not held:\n{}", r.stdout));
    assert!(b12.contains("open PR #12"), "{b12}");
    for d in ["repo-pr-12-base", "repo-verify-pr-12-base"] {
        assert_eq!(
            r.lists_naming(&w(d)),
            vec!["HELD_DIRS"],
            "{d}\n{}",
            r.stdout
        );
    }
    assert!(
        !r.list("LOCAL_BRANCHES")
            .iter()
            .any(|l| l.starts_with("pr-12-verify ")),
        "{}",
        r.stdout
    );

    // A `$HOME` folder a unit works inside is held, not offered in the batch.
    assert!(
        r.entry("HELD_DIRS", &home.join("lab"))
            .is_some_and(|e| e.contains("live deck unit")),
        "{}",
        r.stdout
    );
    assert!(
        r.entry("UNRECOGNISED", &home.join("lab")).is_none(),
        "{}",
        r.stdout
    );

    // The detached checkout at the verify merge loses nothing: its commits are
    // the PR's and a merge of `main`, and the build dir is not uncommitted work.
    let base = r
        .entry("DETACHED_WORKTREES", &w("repo-verify-base"))
        .unwrap_or_else(|| panic!("repo-verify-base missing:\n{}", r.stdout));
    assert!(
        base.contains("every commit is on a remote or in a merged PR"),
        "{base}"
    );
    assert!(
        !base.contains("UNCOMMITTED") && !base.contains("UNPUSHED"),
        "{base}"
    );
    let out = sb.run_raw(
        &w("repo-active"),
        &["--build-dirs", w("repo-verify-base").to_str().unwrap()],
        None,
    );
    let out = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.contains(&format!("BUILD_DIR: {}\n", build.display())),
        "{out}"
    );

    // Unrecognised entries are listed; projects, hidden and standard ones not.
    let unrec = r.list("UNRECOGNISED");
    for p in [
        w("code-to-usb.sh"),
        home.join("dev"),
        home.join("Downloads/ci.log"),
    ] {
        assert!(
            r.entry("UNRECOGNISED", &p)
                .is_some_and(|e| e.contains("|size=") && e.contains("|modified=")),
            "{} not listed:\n{}",
            p.display(),
            r.stdout
        );
    }
    for p in [
        home.join("Documents"),
        home.join(".hidden"),
        home.join("project"),
        w("other-project"),
        w("repo-scratch"),
    ] {
        assert!(
            r.entry("UNRECOGNISED", &p).is_none(),
            "{} listed: {unrec:?}",
            p.display()
        );
    }

    // A deck answer that cannot be read with certainty — an agent with no
    // folder, an escaped character, something other than an array — makes the
    // check unavailable, and then nothing is offered as merged or abandoned.
    for bad in [
        roles.replacen("\"folder\":\"", "\"folder\":\"\",\"was\":\"", 1),
        roles.replacen("\"folder\":\"", "\"folder\":\"\\u0041", 1),
        "{\"folder\":\"/\"}".to_string(),
    ] {
        fs::write(sb.at("fixtures/roles.json"), &bad).unwrap();
        let r = sb.run(&w("repo-active"), None);
        assert_eq!(r.key("DECK_CHECK"), "unavailable", "{bad}\n{}", r.stdout);
        for list in ["WORKTREES", "ABANDONED_WORKTREES", "LOCAL_BRANCHES"] {
            assert!(r.list(list).is_empty(), "{list} with {bad}:\n{}", r.stdout);
        }
    }

    // `gh` unreachable: nothing is offered as merged or abandoned. The deck
    // unreachable: DECK_CHECK says so.
    fs::write(sb.at("fixtures/gh-fail"), "").unwrap();
    fs::remove_file(sb.at("fixtures/roles.json")).unwrap();
    let r = sb.run(&w("repo-active"), None);
    assert_eq!(r.key("GH_CHECK"), "unavailable", "{}", r.stdout);
    assert_eq!(r.key("DECK_CHECK"), "unavailable", "{}", r.stdout);
    for list in [
        "WORKTREES",
        "ABANDONED_WORKTREES",
        "LOCAL_BRANCHES",
        "REMOTE_BRANCHES",
    ] {
        assert!(
            r.list(list).is_empty(),
            "{list} not empty without gh:\n{}",
            r.stdout
        );
    }
}

/// A tool on the sandbox's `PATH` that stalls on one argument, ignoring the
/// TERM a bound sends it, as a walk blocked in the kernel would, and otherwise
/// runs the real tool, found by dropping the sandbox's `bin` from `PATH`. The
/// stall ends on its own after 30 seconds, so a bound that waits for it makes
/// the test fail on its timing check rather than hang.
fn stall_on(sb: &Sandbox, tool: &str, arg: &Path) {
    let stub = sb.at("bin").join(tool);
    fs::write(
        &stub,
        format!(
            "#!/usr/bin/env bash\n\
             for a in \"$@\"; do\n\
               if [ \"$a\" = '{arg}' ]; then trap '' TERM; exec sleep 30; fi\n\
             done\n\
             PATH=\"${{PATH#*:}}\" exec {tool} \"$@\"\n",
            arg = arg.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Scenario: give the sandbox a macOS-shaped `$HOME` (`Library`, `Movies`,
/// `Applications`, a file in `Downloads`, and an unknown `dev` folder), run
/// `cleanup.sh` once as on Linux and once with `uname -s` answering Darwin,
/// again on Darwin with `$HOME` being the folder the checkout sits in, then
/// with `du` and `find` stalling on one folder under a one-second bound; the
/// standard folders are never listed, on Darwin no `Downloads` is read and the
/// report says it was not checked, and the stalled folder is listed as not
/// measured instead of holding the scan up (#2754).
#[test]
fn a_macos_home_is_scanned_without_its_standard_folders_or_downloads_and_no_entry_stalls_it() {
    if !tool_present("bash") || !tool_present("git") {
        eprintln!("SKIP: cleanup.sh's sandbox test needs bash and git on PATH");
        return;
    }
    let sb = Sandbox::new();
    let repo = sb.build();
    let home = sb.at("home");
    for d in [
        "Library/Caches",
        "Movies",
        "Applications",
        "Downloads",
        "dev",
    ] {
        fs::create_dir_all(home.join(d)).unwrap();
    }
    fs::write(home.join("Library/Caches/big"), "x").unwrap();
    fs::write(home.join("Downloads/ci.log"), "log").unwrap();

    let check = |r: &Report, home: &Path| {
        assert!(
            r.entry("UNRECOGNISED", &home.join("dev")).is_some(),
            "the control entry is missing:\n{}",
            r.stdout
        );
        for d in ["Library", "Movies", "Applications", "Downloads"] {
            assert!(
                r.entry("UNRECOGNISED", &home.join(d)).is_none(),
                "{d} listed:\n{}",
                r.stdout
            );
        }
    };

    // As on Linux: `~/Downloads` is read.
    let r = sb.run(&repo, None);
    check(&r, &home);
    assert_eq!(r.key("DOWNLOADS_CHECK"), "ok", "{}", r.stdout);
    assert!(
        r.entry("UNRECOGNISED", &home.join("Downloads/ci.log"))
            .is_some(),
        "{}",
        r.stdout
    );

    // As on macOS: reading `~/Downloads` can wait forever on a privacy
    // prompt, so it is not read, and the report says it was not checked.
    sb.set_os("Darwin");
    let r = sb.run(&repo, None);
    check(&r, &home);
    assert_eq!(r.key("DOWNLOADS_CHECK"), "unavailable", "{}", r.stdout);
    assert!(!r.mentions("ci.log"), "{}", r.stdout);

    // Nor when `~/Downloads` is a link to a folder elsewhere.
    let elsewhere = sb.at("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("linked.log"), "log").unwrap();
    fs::rename(home.join("Downloads"), sb.at("downloads-real")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join("Downloads")).unwrap();
    let r = sb.run(&repo, None);
    assert_eq!(r.key("DOWNLOADS_CHECK"), "unavailable", "{}", r.stdout);
    assert!(!r.mentions("linked.log"), "{}", r.stdout);
    fs::remove_file(home.join("Downloads")).unwrap();
    // A link into a folder of `$HOME` keeps that folder off the list too.
    fs::create_dir_all(home.join("incoming/downloads")).unwrap();
    fs::write(home.join("incoming/downloads/inner.log"), "log").unwrap();
    std::os::unix::fs::symlink(home.join("incoming/downloads"), home.join("Downloads")).unwrap();
    let r = sb.run(&repo, None);
    assert!(
        r.entry("UNRECOGNISED", &home.join("incoming")).is_none(),
        "{}",
        r.stdout
    );
    assert!(!r.mentions("inner.log"), "{}", r.stdout);
    fs::remove_file(home.join("Downloads")).unwrap();
    fs::remove_dir_all(home.join("incoming")).unwrap();
    fs::rename(sb.at("downloads-real"), home.join("Downloads")).unwrap();

    // A checkout directly under `$HOME` makes `$HOME` the sibling root: the
    // sibling scan then skips what the `$HOME` scan skips.
    let work = sb.at("work");
    for d in ["Library", "Movies", "Applications", "Downloads", "dev"] {
        fs::create_dir_all(work.join(d)).unwrap();
    }
    fs::write(work.join("Downloads/ci.log"), "log").unwrap();
    let work_home = work.to_str().unwrap();
    let r = sb.run_env(&repo, None, &[("HOME", work_home)]);
    check(&r, &work);
    assert_eq!(r.key("DOWNLOADS_CHECK"), "unavailable", "{}", r.stdout);
    assert!(!r.mentions("ci.log"), "{}", r.stdout);
    assert!(
        r.entry("UNRECOGNISED", &work.join("repo")).is_none(),
        "{}",
        r.stdout
    );
    sb.set_os("Linux");

    // One huge folder cannot hold the scan up: `du` and `find` stall on it
    // and ignore TERM, the bound abandons each, and the entry says it was
    // not measured.
    let slow = home.join("dev");
    stall_on(&sb, "du", &slow);
    stall_on(&sb, "find", &slow);
    let started = std::time::Instant::now();
    let r = sb.run_env(&repo, None, &[("CLEANUP_DIR_TIMEOUT", "1")]);
    let took = started.elapsed();
    assert!(
        took < std::time::Duration::from_secs(25),
        "the scan waited on the stalled folder for {took:?}"
    );
    let e = r
        .entry("UNRECOGNISED", &slow)
        .unwrap_or_else(|| panic!("the stalled folder is missing:\n{}", r.stdout));
    assert!(e.contains("|size=? (not measured within 1s)|"), "{e}");
    assert!(e.contains("|modified=? (not measured within 1s)"), "{e}");
}

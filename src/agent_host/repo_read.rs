//! PRD #2662 M9f: read a repository without checking it out.
//!
//! Before a team starts from a repository, or a single agent does, the deck
//! has to know which commit its branch is at, what the project file says
//! there, and what the files that decide its agents' permissions hold. A
//! short-lived host that runs no agent reads them here, out of git's objects:
//! no file of the repository is written to a working tree, so nothing of it
//! can run. Hooks are off ([`crate::git_env::git_at`]), filters have no
//! checkout to run in, submodules are not fetched, redirects are not
//! followed, and git may use no protocol but HTTPS.

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;

use sha2::{Digest as _, Sha256};

use super::repo::{git, git_with};
use crate::agent_link::frame::{RepositoryContents, RepositoryQuestion, WantedFiles, path_inside};
use crate::project_config::CONFIG_FILE_NAME;
use crate::project_resolve::MAX_PROJECT_CONFIG_BYTES;

/// The most files one answer names. A repository with more of them that
/// decide permissions is refused rather than half read.
pub const MAX_FILES: usize = 5_000;

/// How many links one path may pass through.
const MAX_LINKS: usize = 20;

/// The bare repository `question` is answered from, inside the host's work
/// folder: the second question about a commit finds what the first fetched.
const FOLDER: &str = ".dad-read.git";

/// Answer `question` in `work`.
pub fn read(work: &Path, question: &RepositoryQuestion) -> Result<RepositoryContents, String> {
    let dir = work.join(FOLDER);
    if !dir.is_dir() {
        let at = dir.to_string_lossy();
        git(work, &["init", "--quiet", "--bare", "--", &at])?;
    }
    let (branch, commit) = match &question.commit {
        Some(commit) => (question.branch.clone(), commit.clone()),
        None => {
            let (branch, commit) = fetch(&dir, &question.url, question.branch.as_deref())?;
            (Some(branch), commit)
        }
    };
    let tree = Tree::of(&dir, &commit)?;
    let mut blobs = Blobs::open(&dir)?;
    let config = match tree.0.get(CONFIG_FILE_NAME) {
        None => None,
        Some(Entry {
            kind: Kind::File,
            id,
        }) => Some(
            String::from_utf8(blobs.whole(id, MAX_PROJECT_CONFIG_BYTES)?)
                .map_err(|_| format!("{CONFIG_FILE_NAME} is not UTF-8 text"))?,
        ),
        Some(_) => return Err(format!("{CONFIG_FILE_NAME} is not a plain file")),
    };
    let files = tree.files(&question.wanted, &mut blobs)?;
    Ok(RepositoryContents {
        branch,
        commit,
        config,
        files,
    })
}

/// Fetch the one commit `branch` is at, the default branch when none is
/// named: the branch's name, and the commit.
fn fetch(dir: &Path, url: &str, branch: Option<&str>) -> Result<(String, String), String> {
    let branch = match branch {
        Some(branch) => branch.to_string(),
        None => {
            let said = remote(dir, url, &["ls-remote", "--symref", "--", url, "HEAD"])?;
            said.lines()
                .find_map(|line| {
                    line.strip_prefix("ref: refs/heads/")?
                        .strip_suffix("\tHEAD")
                })
                .ok_or("the repository has no default branch: name a branch")?
                .to_string()
        }
    };
    let head = format!("refs/heads/{branch}");
    let refspec = format!("+{head}:{head}");
    let args = [
        "fetch",
        "--quiet",
        "--depth=1",
        "--no-tags",
        "--no-recurse-submodules",
        "--",
        url,
        &refspec,
    ];
    remote(dir, url, &args)?;
    let commit = git(
        dir,
        &["rev-parse", "--verify", &format!("{head}^{{commit}}")],
    )?;
    Ok((branch, commit))
}

/// [`git`] for a command that talks to the repository's host, over HTTPS
/// alone. The deck has already refused any other URL; the plain HTTP a
/// stand-in for a git host speaks is let through in `e2e` builds, and a path
/// in the unit tests.
fn remote(dir: &Path, url: &str, args: &[&str]) -> Result<String, String> {
    let mut config = vec![
        "-c",
        "protocol.allow=never",
        "-c",
        "protocol.https.allow=always",
    ];
    if cfg!(feature = "e2e") && url.starts_with("http://") {
        config.extend(["-c", "protocol.http.allow=always"]);
    }
    if cfg!(test) && url.starts_with('/') {
        config.extend(["-c", "protocol.file.allow=always"]);
    }
    git_with(dir, &config, args)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Link,
    /// A submodule: git holds only its commit.
    Module,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    kind: Kind,
    id: String,
}

/// Every file of a commit, by its path.
struct Tree(BTreeMap<String, Entry>);

impl Tree {
    fn of(dir: &Path, commit: &str) -> Result<Self, String> {
        let listed = git(dir, &["ls-tree", "-r", "-z", "--full-tree", commit])?;
        let mut entries = BTreeMap::new();
        for line in listed.split('\0').filter(|line| !line.is_empty()) {
            let (about, path) = line.split_once('\t').ok_or("git listed a file oddly")?;
            let mut about = about.split(' ');
            let (mode, _, id) = (about.next(), about.next(), about.next());
            let kind = match mode {
                Some("120000") => Kind::Link,
                Some("160000") => Kind::Module,
                _ => Kind::File,
            };
            let id = id.ok_or("git listed a file oddly")?.to_string();
            // Two names that are not UTF-8 can read the same; neither may
            // hide the other.
            let mut path = path.to_string();
            while entries.contains_key(&path) {
                path.push(char::REPLACEMENT_CHARACTER);
            }
            entries.insert(path, Entry { kind, id });
        }
        Ok(Self(entries))
    }

    /// The files of `wanted`, by the path an agent finds each at, with the
    /// SHA-256 of its bytes. A link inside the repository is followed, since
    /// the agent follows it: what it leads to is listed under the link's own
    /// path. One that leads out of the repository is listed as itself.
    fn files(
        &self,
        wanted: &WantedFiles,
        blobs: &mut Blobs,
    ) -> Result<BTreeMap<String, String>, String> {
        let mut found = BTreeMap::new();
        for path in wanted.select(self.0.keys()) {
            self.add(path, path, 0, blobs, &mut found)?;
        }
        for path in &wanted.paths {
            if let Some(real) = self.real(path, blobs)? {
                self.add(path, &real, 0, blobs, &mut found)?;
            }
        }
        Ok(found)
    }

    /// Put what is at `real`, a file or a folder, into `found` as `seen`.
    fn add(
        &self,
        seen: &str,
        real: &str,
        links: usize,
        blobs: &mut Blobs,
        found: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        if links > MAX_LINKS {
            return Err(format!("{seen} is a link that leads back to itself"));
        }
        let Some(entry) = self.0.get(real) else {
            let folder = format!("{real}/");
            let inside: Vec<&String> = self
                .0
                .range(folder.clone()..)
                .map(|(path, _)| path)
                .take_while(|path| path.starts_with(&folder))
                .collect();
            for path in inside {
                let seen = format!("{seen}/{}", &path[folder.len()..]);
                self.add(&seen, path, links + 1, blobs, found)?;
            }
            return Ok(());
        };
        let holds = match entry.kind {
            Kind::File => blobs.sha256(&entry.id)?,
            Kind::Module => format!("submodule {}", entry.id),
            Kind::Link => {
                let to = blobs.whole(&entry.id, 4096)?;
                let to = String::from_utf8_lossy(&to).into_owned();
                let target = path_inside(parent(real), &to);
                match target.map(|t| self.real(&t, blobs)).transpose()?.flatten() {
                    Some(target) => return self.add(seen, &target, links + 1, blobs, found),
                    None => format!("link {to}"),
                }
            }
        };
        found.insert(seen.to_string(), holds);
        if found.len() > MAX_FILES {
            return Err(format!(
                "more than {MAX_FILES} files of the repository decide what its agents may do"
            ));
        }
        Ok(())
    }

    /// The path `path` leads to once every folder on the way that is a link
    /// is followed; `None` when nothing in the repository is there.
    fn real(&self, path: &str, blobs: &mut Blobs) -> Result<Option<String>, String> {
        let mut path = path.to_string();
        for _ in 0..MAX_LINKS {
            let link = path
                .match_indices('/')
                .map(|(at, _)| at)
                .find(|at| matches!(self.0.get(&path[..*at]), Some(e) if e.kind == Kind::Link));
            let Some(at) = link else {
                let folder = format!("{path}/");
                let folder_there = self
                    .0
                    .range(folder.clone()..)
                    .next()
                    .is_some_and(|(p, _)| p.starts_with(&folder));
                return Ok((self.0.contains_key(&path) || folder_there).then_some(path));
            };
            let to = blobs.whole(&self.0[&path[..at]].id, 4096)?;
            let to = String::from_utf8_lossy(&to).into_owned();
            let Some(target) = path_inside(parent(&path[..at]), &to) else {
                return Ok(None);
            };
            path = path_inside(&target, &path[at + 1..]).unwrap_or_default();
        }
        Ok(None)
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The repository's file contents, from one `git cat-file` that stays open.
struct Blobs {
    child: std::process::Child,
    ask: std::process::ChildStdin,
    answers: BufReader<std::process::ChildStdout>,
}

impl Blobs {
    fn open(dir: &Path) -> Result<Self, String> {
        let mut child = crate::git_env::git_at(dir)
            .args(["cat-file", "--batch"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run git on the agent's host: {e}"))?;
        let ask = child.stdin.take().expect("stdin is piped");
        let answers = BufReader::new(child.stdout.take().expect("stdout is piped"));
        Ok(Self {
            child,
            ask,
            answers,
        })
    }

    /// Hand the bytes of blob `id` to `take`, piece by piece; refused when
    /// they are more than `limit`.
    fn each(
        &mut self,
        id: &str,
        limit: Option<u64>,
        take: &mut dyn FnMut(&[u8]),
    ) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("git could not read the repository: {e}");
        writeln!(self.ask, "{id}").map_err(failed)?;
        self.ask.flush().map_err(failed)?;
        let mut header = String::new();
        self.answers.read_line(&mut header).map_err(failed)?;
        let size: u64 = header
            .trim_end()
            .split_once(" blob ")
            .and_then(|(_, size)| size.parse().ok())
            .ok_or("git could not read a file of the repository")?;
        if let Some(limit) = limit.filter(|limit| size > *limit) {
            return Err(format!(
                "a file of the repository that must be read whole is larger than {limit} bytes"
            ));
        }
        let mut left = size;
        let mut piece = [0u8; 16 << 10];
        while left > 0 {
            let want = piece.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            self.answers
                .read_exact(&mut piece[..want])
                .map_err(failed)?;
            take(&piece[..want]);
            left -= want as u64;
        }
        // The line end after the bytes.
        self.answers.read_exact(&mut piece[..1]).map_err(failed)
    }

    fn whole(&mut self, id: &str, limit: u64) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        self.each(id, Some(limit), &mut |piece| bytes.extend_from_slice(piece))?;
        Ok(bytes)
    }

    fn sha256(&mut self, id: &str) -> Result<String, String> {
        let mut hash = Sha256::new();
        self.each(id, None, &mut |piece| hash.update(piece))?;
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_env::fixture_git;
    use spec::spec;
    use std::path::PathBuf;

    struct Fixture {
        _scratch: tempfile::TempDir,
        root: PathBuf,
        remote: PathBuf,
        work: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let scratch = crate::test_temp::tempdir().unwrap();
            let root = scratch.path().canonicalize().unwrap();
            let (remote, work) = (root.join("remote"), root.join("work"));
            std::fs::create_dir(&remote).unwrap();
            std::fs::create_dir(&work).unwrap();
            let f = Self {
                _scratch: scratch,
                root,
                remote,
                work,
            };
            f.git(&["init", "-q", "-b", "main"]);
            f
        }

        fn git(&self, args: &[&str]) -> String {
            let out = fixture_git(&self.remote, &self.root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        }

        fn write(&self, path: &str, text: &str) {
            let at = self.remote.join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }

        fn link(&self, path: &str, to: &str) {
            let at = self.remote.join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, at).unwrap();
        }

        fn commit(&self) -> String {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
            self.git(&["rev-parse", "HEAD"])
        }

        /// A path stands for the URL: there is no git host in this test.
        fn ask(&self, branch: Option<&str>, wanted: WantedFiles) -> RepositoryQuestion {
            RepositoryQuestion {
                url: self.remote.to_str().unwrap().into(),
                branch: branch.map(Into::into),
                commit: None,
                wanted,
            }
        }
    }

    fn sha(text: &str) -> String {
        Sha256::digest(text)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn named(names: &[&str]) -> WantedFiles {
        WantedFiles {
            anywhere: names.iter().map(|n| n.to_string()).collect(),
            ..Default::default()
        }
    }

    /// Scenario: A host is asked about a repository with no branch named, then with one. It answers with the branch, its commit and the project file there, and nothing of the repository lands in the work folder but git's own objects. Asked again for the first commit after the branch moved on, it still answers for that commit.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_a_branch_is_resolved_without_a_checkout() {
        let f = Fixture::new();
        f.write(".dot-agent-deck.toml", "# main");
        let main = f.commit();
        f.git(&["checkout", "-q", "-b", "feature/x"]);
        f.write(".dot-agent-deck.toml", "# feature");
        let feature = f.commit();
        f.git(&["checkout", "-q", "main"]);

        let read_at = |ask: &RepositoryQuestion| read(&f.work, ask).unwrap();
        let first = read_at(&f.ask(None, Default::default()));
        assert_eq!(first.branch.as_deref(), Some("main"));
        assert_eq!(
            (&first.commit, first.config.as_deref()),
            (&main, Some("# main"))
        );
        let other = read_at(&f.ask(Some("feature/x"), Default::default()));
        assert_eq!(
            (&other.commit, other.config.as_deref()),
            (&feature, Some("# feature"))
        );

        f.write(".dot-agent-deck.toml", "# later");
        f.commit();
        let again = RepositoryQuestion {
            commit: Some(main.clone()),
            ..f.ask(Some("main"), Default::default())
        };
        assert_eq!(read_at(&again).config.as_deref(), Some("# main"));

        let made: Vec<_> = std::fs::read_dir(&f.work)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(made, [FOLDER]);
        assert!(!f.work.join(FOLDER).join(".dot-agent-deck.toml").exists());
    }

    /// Scenario: A repository keeps agent settings at its top, in a package, behind a linked skill folder and in a plugin. The host lists each under the path an agent finds it at, with its content's hash; a link out of the repository is listed as itself, and files nobody asked for are not listed.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_wanted_files_are_found_in_any_folder_and_through_links() {
        let f = Fixture::new();
        f.write(".claude/settings.json", "top");
        f.write("packages/app/.claude/settings.json", "app");
        f.write("tools/review/SKILL.md", "review");
        f.link(".claude/skills/review", "../../tools/review");
        f.link(".claude/skills/away", "/etc");
        f.write("plug/.claude-plugin/plugin.json", "{}");
        f.write("plug/hooks/hooks.json", "hooks");
        f.write("plug/src/main.rs", "code");
        f.write("hooks/hooks.json", "not a plugin's");
        f.write("ci/settings.json", "ci");
        f.write("my.claude/settings.json", "another name");
        f.commit();
        let wanted = WantedFiles {
            plugin_markers: vec![".claude-plugin".into()],
            plugin_parts: vec!["hooks".into()],
            paths: vec!["ci/settings.json".into(), "no/such".into()],
            ..named(&[".claude", ".claude-plugin"])
        };
        let files = read(&f.work, &f.ask(None, wanted)).unwrap().files;
        let expected = [
            (".claude/settings.json", sha("top")),
            (".claude/skills/away", "link /etc".to_string()),
            (".claude/skills/review/SKILL.md", sha("review")),
            ("ci/settings.json", sha("ci")),
            ("packages/app/.claude/settings.json", sha("app")),
            ("plug/.claude-plugin/plugin.json", sha("{}")),
            ("plug/hooks/hooks.json", sha("hooks")),
        ];
        let expected: BTreeMap<String, String> =
            expected.into_iter().map(|(p, h)| (p.into(), h)).collect();
        assert_eq!(files, expected);
    }

    /// Scenario: A repository has a link that leads back to itself, then a project file that is a link, then no such branch. Each question is answered with the reason and none hangs.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_what_cannot_be_read_is_said() {
        let f = Fixture::new();
        f.link(".claude/loop", "../.claude");
        f.commit();
        let why = read(&f.work, &f.ask(None, named(&[".claude"]))).unwrap_err();
        assert!(why.contains("leads back to itself"), "{why}");

        let f = Fixture::new();
        f.link(".dot-agent-deck.toml", "elsewhere.toml");
        f.commit();
        let why = read(&f.work, &f.ask(None, Default::default())).unwrap_err();
        assert!(why.contains("not a plain file"), "{why}");
        let why = read(&f.work, &f.ask(Some("gone"), Default::default())).unwrap_err();
        assert!(why.contains("gone"), "{why}");
    }

    /// Scenario: A host is asked about a repository over plain HTTP, over SSH and through a command. Git refuses each protocol without trying it.
    #[spec("substrate/trust/002")]
    #[test]
    fn trust_002_only_https_is_spoken() {
        let f = Fixture::new();
        for url in ["ssh://127.0.0.1:1/x", "git://127.0.0.1:1/x", "ext::true"] {
            let ask = RepositoryQuestion {
                url: url.into(),
                ..f.ask(None, Default::default())
            };
            let why = read(&f.work, &ask).unwrap_err();
            assert!(why.contains("not allowed"), "{url}: {why}");
        }
    }
}
